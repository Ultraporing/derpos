//! Changing the content of a file. The part of the file that changes is written anew as a whole (copy on write):
//! the extents that overlap it are dropped, new ones are written to free space.

use super::txn::{insert, remove};
use super::write::NODATASUM;
use super::*;

const INLINE_LIMIT: u64 = 2048;
/// The largest extent written: its checksums still fit into one small item.
const PIECE: u64 = 1 << 20;
const XATTR_ITEM: u8 = 24;
const CAPABILITY: &[u8] = b"security.capability";

/// A file extent item as far as changes need it.
struct Span {
    key: Key,
    data: Vec<u8>,
    /// File bytes covered.
    start: u64,
    end: u64,
    inline: bool,
}

/// What a change does to the inode's count of bytes used.
#[derive(Default)]
struct Usage {
    added: u64,
    removed: u64,
}

impl Btrfs {
    fn spans(&mut self, node: Node) -> Result<Vec<Span>> {
        let tree = self.tree(node.tree)?;
        let low = Key::new(node.ino, EXTENT_DATA, 0);
        let items = self.search(tree, low, Key::new(node.ino, EXTENT_DATA, u64::MAX))?;
        let mut spans: Vec<Span> = Vec::new();
        for (key, data) in items {
            // no encryption and no other encoding
            if data.len() < 21 || data[17..20] != [0; 3] {
                return Err("btrfs: the file has a kind of extent that cannot be changed");
            }
            let (inline, length) = match data[20] {
                0 => (true, le64(&data, 8)?),
                1 | 2 if data.len() >= 53 => (false, le64(&data, 45)?),
                _ => return Err(BAD),
            };
            let end = key.offset.checked_add(length).ok_or(BAD)?;
            if inline && key.offset != 0 || spans.last().is_some_and(|s| s.end > key.offset) {
                return Err(BAD);
            }
            spans.push(Span { start: key.offset, end, inline, key, data });
        }
        Ok(spans)
    }

    /// Removes one extent item and lets go of its data. Returns the bytes the file used for it.
    pub(super) fn remove_extent(&mut self, node: Node, key: Key, data: &[u8]) -> Result<u64> {
        self.modify(node.tree, key, |items| remove(items, key).map(|_| ()))?;
        if *data.get(20).ok_or(BAD)? == 0 {
            return le64(data, 8);
        }
        let (disk, disk_length, skip, length) = (le64(data, 21)?, le64(data, 29)?, le64(data, 37)?, le64(data, 45)?);
        if disk == 0 {
            return Ok(0); // a hole
        }
        self.drop_data_ref(disk, disk_length, node, key.offset.wrapping_sub(skip))?;
        Ok(length)
    }

    fn put_item(&mut self, node: Node, key: Key, data: Vec<u8>) -> Result<()> {
        self.modify(node.tree, key, |items| insert(items, key, data))
    }

    fn put_hole(&mut self, node: Node, from: u64, to: u64) -> Result<()> {
        // with "no holes" a gap needs no record
        if from >= to || le64(&self.txn.superblock, 0xBC)? & 0x200 != 0 {
            return Ok(());
        }
        let mut data = alloc::vec![0u8; 53];
        data[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
        data[8..16].copy_from_slice(&(to - from).to_le_bytes());
        data[20] = 1;
        data[45..53].copy_from_slice(&(to - from).to_le_bytes());
        self.put_item(node, Key::new(node.ino, EXTENT_DATA, from), data)
    }

    /// Writes `from..to` (whole sectors) as new extents: the old content up to `keep`, `patch` over it, zeros else.
    #[allow(clippy::too_many_arguments)]
    fn put_data(
        &mut self,
        node: Node,
        old: &mut extents::Layout,
        keep: u64,
        patch: (u64, &[u8]),
        from: u64,
        to: u64,
        sums: bool,
    ) -> Result<u64> {
        let mut at = from;
        while at < to {
            let (bytenr, length) = self.allocate((to - at).min(PIECE))?;
            let mut buffer = Vec::new();
            buffer.try_reserve_exact(length as usize).map_err(|_| "out of memory")?;
            buffer.resize(length as usize, 0u8);
            if at < keep {
                let n = (keep - at).min(length) as usize;
                self.fill(old, at, &mut buffer[..n])?;
            }
            let (start, data) = patch;
            let (low, high) = (at.max(start), (at + length).min(start + data.len() as u64));
            if low < high {
                let source = &data[(low - start) as usize..(high - start) as usize];
                buffer[(low - at) as usize..(high - at) as usize].copy_from_slice(source);
            }
            self.write_logical(bytenr, &buffer)?;
            self.new_data_extent(bytenr, length, node, at)?;
            if sums {
                self.add_sums(bytenr, &buffer)?;
            }
            let mut item = alloc::vec![0u8; 53];
            item[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
            item[8..16].copy_from_slice(&length.to_le_bytes());
            item[20] = 1;
            item[21..29].copy_from_slice(&bytenr.to_le_bytes());
            item[29..37].copy_from_slice(&length.to_le_bytes());
            item[45..53].copy_from_slice(&length.to_le_bytes());
            self.put_item(node, Key::new(node.ino, EXTENT_DATA, at), item)?;
            at += length;
        }
        Ok(to - from)
    }

    /// Writes `patch` at `offset` of a regular file and makes it `size` bytes long.
    pub(super) fn change_content(&mut self, node: Node, offset: u64, patch: &[u8], size: u64) -> Result<()> {
        let inode = self.inode_item(node)?;
        let mode = le32(&inode, 52)?;
        if mode & 0xF000 != 0x8000 {
            return Err("not a regular file");
        }
        Self::unprotected(&inode)?;
        self.keep_reserve();
        let sector = self.sector_size()?;
        // far below the point where offsets could overflow
        if size > 1 << 60 {
            return Err("file too large");
        }
        let old_size = le64(&inode, 16)?;
        let sums = le64(&inode, 64)? & NODATASUM == 0;
        let spans = self.spans(node)?;
        let mut old = self.layout(node, old_size)?;
        let end = offset.checked_add(patch.len() as u64).ok_or("file too large")?;
        let inline = spans.first().is_some_and(|s| s.inline);
        let to_inline = size <= INLINE_LIMIT && size < sector;
        let up = |v: u64| v.checked_next_multiple_of(sector).ok_or("damaged btrfs: a size");
        let down = |v: u64| v / sector * sector;
        let old_end = up(old_size)?;

        // which part of the file is rewritten: [low, high); and a hole in [gap.0, gap.1)
        let (mut low, mut high, mut gap) = (0, u64::MAX, (0, 0));
        // (an extent that reaches over the old end is rewritten like any other)
        let straddles = spans.iter().any(|s| s.start < old_end && s.end > old_end);
        let past = !to_inline && down(offset) > old_end && !straddles;
        if past && !inline {
            // a write past the end: what is there stays, the gap becomes a hole
            low = old_end;
            gap = (old_end, if patch.is_empty() { up(size)? } else { down(offset) });
        } else if !to_inline && !inline {
            low = down(offset.min(old_size));
            if size >= old_size {
                high = if patch.is_empty() { up(size)? } else { up(end)? };
            }
            for s in &spans {
                if s.start < high && s.end > low {
                    low = low.min(s.start);
                    if high != u64::MAX {
                        high = high.max(s.end);
                    }
                }
            }
        }

        // the old bytes that stay must be sound, or their damage would get a fresh checksum
        let keep = old_size.min(size);
        let write_end = if to_inline { size } else { high.min(up(size)?) };
        let (copy_from, copy_to) = match (past, inline) {
            (true, false) => (0, 0), // only new bytes are written
            (true, true) => (0, old_size),
            (false, _) => (low, keep.min(write_end)),
        };
        if sums {
            for s in spans.iter().filter(|s| !s.inline && s.start < copy_to && s.end > copy_from) {
                let replaced = offset <= s.start && end >= s.end.min(keep);
                if !replaced {
                    self.verify_extent(&s.data)?;
                }
            }
        }
        let mut whole = Vec::new();
        if to_inline {
            whole.resize(size as usize, 0u8);
            if keep > 0 {
                self.fill(&mut old, 0, &mut whole[..keep as usize])?;
            }
            if offset < size {
                let n = patch.len().min((size - offset) as usize);
                whole[offset as usize..offset as usize + n].copy_from_slice(&patch[..n]);
            }
        }

        let mut usage = Usage::default();
        for s in spans.iter().filter(|s| s.start < high && s.end > low) {
            usage.removed += self.remove_extent(node, s.key, &s.data)?;
        }
        if to_inline {
            if size > 0 {
                let mut item = alloc::vec![0u8; 21];
                item[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
                item[8..16].copy_from_slice(&size.to_le_bytes());
                item.extend_from_slice(&whole);
                self.put_item(node, Key::new(node.ino, EXTENT_DATA, 0), item)?;
                usage.added += size;
            }
        } else if past {
            if inline {
                usage.added += self.put_data(node, &mut old, old_size, (0, &[]), 0, old_end, sums)?;
                gap = (old_end, if patch.is_empty() { up(size)? } else { down(offset) });
            }
            self.put_hole(node, gap.0, gap.1)?;
            if !patch.is_empty() {
                usage.added += self.put_data(node, &mut old, 0, (offset, patch), down(offset), up(end)?, sums)?;
            }
        } else {
            usage.added += self.put_data(node, &mut old, keep, (offset, patch), low, write_end, sums)?;
        }
        self.drop_capability(node)?;
        self.update_inode(node, true, |inode| {
            let used = le64(inode, 24)?.checked_sub(usage.removed).and_then(|u| u.checked_add(usage.added));
            inode[16..24].copy_from_slice(&size.to_le_bytes());
            inode[24..32].copy_from_slice(&used.ok_or(BAD)?.to_le_bytes());
            // as Linux does on a write: the file loses the right to run as its owner or group
            let group = if mode & 0o010 != 0 { 0o2000 } else { 0 };
            inode[52..56].copy_from_slice(&(mode & !(0o4000 | group)).to_le_bytes());
            Ok(())
        })
    }

    /// Linux takes the file capabilities from a file that is written.
    fn drop_capability(&mut self, node: Node) -> Result<()> {
        let tree = self.tree(node.tree)?;
        let hash = crate::crc32c::update(0xFFFF_FFFE, CAPABILITY) as u64;
        let key = Key::new(node.ino, XATTR_ITEM, hash);
        let Some((_, data)) = self.search(tree, key, key)?.pop() else { return Ok(()) };
        let length = 30 + le16(&data, 25)? as usize + le16(&data, 27)? as usize;
        if data.get(30..30 + CAPABILITY.len()) != Some(CAPABILITY) || length != data.len() {
            return Err("btrfs: the file has capabilities that cannot be removed");
        }
        self.modify(node.tree, key, |items| remove(items, key).map(|_| ()))
    }
}
