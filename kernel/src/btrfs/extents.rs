//! File content: the extents of a file (inline, regular, preallocated, holes, compressed) and reading a range of
//! them. Whole and positional reads go the same way.

use super::*;
use crate::crypto::{inflate, lzo, zstd};

/// The most btrfs puts into one compressed extent, packed or unpacked: larger values mean damage.
const MAX_PACKED: u64 = 128 * 1024;
/// A positional read looks up the extents of a piece of the file this long, not of all of it: a large fragmented file
/// has more of them than one search takes (and than are worth keeping).
const WINDOW: u64 = 4 << 20;

/// Where a file's bytes are. Holes and preallocated extents are not listed: they read as zeros.
pub(super) struct Layout {
    pub(super) size: u64,
    /// The part of the file whose extents are listed.
    known: (u64, u64),
    /// In file order.
    extents: Vec<Extent>,
    /// The compressed extent unpacked last, and what names it: small reads in a row need it once.
    unpacked: Option<(Packed, Vec<u8>)>,
}

struct Extent {
    start: u64,
    length: u64,
    data: Data,
}

enum Data {
    Inline { raw: Vec<u8>, compression: u8, ram: u64 },
    Plain { logical: u64 },
    Packed { packed: Packed, skip: u64 },
}

/// A compressed extent on the disk.
#[derive(Clone, Copy, PartialEq)]
struct Packed {
    logical: u64,
    length: u64,
    compression: u8,
    ram: u64,
}

impl Layout {
    /// Can `length` bytes from `offset` on be read with this?
    pub(super) fn covers(&self, offset: u64, length: usize) -> bool {
        let end = offset.saturating_add(length as u64).min(self.size);
        offset >= self.known.0 && end <= self.known.1
    }
}

impl Btrfs {
    /// The layout for a positional read: of the windows that the range reaches into.
    pub(super) fn layout_around(&mut self, node: Node, size: u64, offset: u64, length: usize) -> Result<Layout> {
        let from = offset.min(size) / WINDOW * WINDOW;
        let end = offset.saturating_add(length as u64).min(size);
        self.layout(node, size, from, end.max(from.saturating_add(WINDOW)))
    }

    /// The extents of a file of `size` bytes that reach into `from..to`.
    pub(super) fn layout(&mut self, node: Node, size: u64, from: u64, to: u64) -> Result<Layout> {
        let tree = self.tree(node.tree)?;
        let key = |offset| Key::new(node.ino, EXTENT_DATA, offset);
        // the extent that starts at or before `from` may reach into the range
        let before = self.last_before(tree, key(from.saturating_add(1)))?;
        let first = before.filter(|k| k.object == node.ino && k.kind == EXTENT_DATA).map_or(from, |k| k.offset);
        let items = self.search(tree, key(first), key(to.min(size).saturating_sub(1)))?;
        let mut extents = Vec::new();
        for (key, e) in items {
            if key.offset >= size {
                continue;
            }
            let (ram, compression, kind) = (le64(&e, 8)?, *e.get(16).ok_or(BAD)?, *e.get(20).ok_or(BAD)?);
            if *e.get(17).ok_or(BAD)? != 0 || le16(&e, 18)? != 0 {
                return Err("btrfs: encrypted or specially encoded extent");
            }
            let (length, data) = match kind {
                0 => {
                    let raw = e.get(21..).ok_or(BAD)?.to_vec();
                    if compression != 0 && ram > MAX_PACKED {
                        return Err(BAD);
                    }
                    let length = if compression == 0 { raw.len() as u64 } else { ram };
                    (length, Data::Inline { raw, compression, ram })
                }
                1 => {
                    let (disk, disk_len, skip, num) = (le64(&e, 21)?, le64(&e, 29)?, le64(&e, 37)?, le64(&e, 45)?);
                    if disk == 0 {
                        continue; // a hole
                    }
                    let data = if compression == 0 {
                        Data::Plain { logical: disk.checked_add(skip).ok_or(BAD)? }
                    } else {
                        if disk_len > MAX_PACKED || ram > MAX_PACKED {
                            return Err(BAD);
                        }
                        Data::Packed { packed: Packed { logical: disk, length: disk_len, compression, ram }, skip }
                    };
                    (num, data)
                }
                _ => continue, // preallocated: zeros
            };
            extents.push(Extent { start: key.offset, length, data });
        }
        // the items of a sound tree are in order already
        extents.sort_unstable_by_key(|e| e.start);
        // overlapping extents would give a positional read other bytes than a whole read
        if extents.windows(2).any(|w| w[0].start.saturating_add(w[0].length) > w[1].start) {
            return Err(BAD);
        }
        Ok(Layout { size, known: (from, to), extents, unpacked: None })
    }

    /// Fills `out` with the file's bytes from `offset` on; the range must lie within the file.
    pub(super) fn fill(&self, file: &mut Layout, offset: u64, out: &mut [u8]) -> Result<()> {
        out.fill(0);
        let end = offset.saturating_add(out.len() as u64);
        // the last extent starting at or before the range is the first that can reach into it
        let first = file.extents.partition_point(|e| e.start <= offset).saturating_sub(1);
        for extent in &file.extents[first..] {
            if extent.start >= end {
                break;
            }
            let (from, to) = (extent.start.max(offset), extent.start.saturating_add(extent.length).min(end));
            if from >= to {
                continue;
            }
            let within = from - extent.start;
            let target = &mut out[(from - offset) as usize..(to - offset) as usize];
            match &extent.data {
                Data::Inline { raw, compression, ram } => {
                    let data = Self::decode(raw, *compression, *ram)?;
                    let piece = data.get(within as usize..).unwrap_or_default();
                    let n = piece.len().min(target.len());
                    target[..n].copy_from_slice(&piece[..n]);
                }
                Data::Plain { logical } => self.read_logical(logical.checked_add(within).ok_or(BAD)?, target)?,
                Data::Packed { packed, skip } => {
                    if file.unpacked.as_ref().is_none_or(|last| last.0 != *packed) {
                        let mut raw = alloc::vec![0u8; packed.length as usize];
                        self.read_logical(packed.logical, &mut raw)?;
                        file.unpacked = Some((*packed, Self::decode(&raw, packed.compression, packed.ram)?));
                    }
                    let Some((_, data)) = &file.unpacked else { return Err(BAD) };
                    let start = skip.checked_add(within).and_then(|s| usize::try_from(s).ok()).ok_or(BAD)?;
                    let piece = data.get(start..start.checked_add(target.len()).ok_or(BAD)?).ok_or(BAD)?;
                    target.copy_from_slice(piece);
                }
            }
        }
        Ok(())
    }

    /// The first `max` bytes of a file.
    pub(super) fn content(&mut self, node: Node, max: u64) -> Result<Vec<u8>> {
        let size = self.inode(node)?.size.min(max);
        let mut file = self.layout(node, size, 0, size)?;
        let mut out = crate::mem::file_buffer(size as usize)?;
        self.fill(&mut file, 0, &mut out)?;
        Ok(out)
    }

    /// btrfs LZO: a total length, then pieces of one sector each (length and LZO1X data),
    /// none of which crosses a 4 KiB page.
    fn lzo(raw: &[u8], ram: u64) -> Result<Vec<u8>> {
        let total = (le32(raw, 0)? as usize).min(raw.len());
        let mut out = Vec::new();
        let mut at = 4;
        while at + 4 <= total && (out.len() as u64) < ram {
            if 4096 - at % 4096 < 4 {
                at = at.next_multiple_of(4096);
                continue;
            }
            let length = le32(raw, at)? as usize;
            at += 4;
            let piece = raw.get(at..at.checked_add(length).ok_or(BAD)?).ok_or(BAD)?;
            out.extend_from_slice(&lzo::decompress(piece, 8192)?);
            at += length;
            if out.len() as u64 > ram.min(max_file()) + 8192 {
                return Err(BAD);
            }
        }
        out.truncate(ram as usize);
        Ok(out)
    }

    fn decode(raw: &[u8], compression: u8, ram: u64) -> Result<Vec<u8>> {
        match compression {
            0 => Ok(raw.to_vec()),
            1 => {
                // the stream may hold the zero padding of the last page: cut at ram_bytes
                let mut data = inflate::zlib_decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            3 => {
                let mut data = zstd::decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            2 => Self::lzo(raw, ram),
            _ => Err("btrfs: unknown compression"),
        }
    }
}
