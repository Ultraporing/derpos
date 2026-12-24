//! The records of a volume's file system tree (Apple File System Reference, "File-System Objects"): inodes,
//! directory entries, extended attributes and file extents, all keyed by an object id and a record type.

use super::Container;
use super::btree::Search;
use super::container::Fs;
use super::format::{BAD, le16, le32, le64};
use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;

const INODE: u64 = 3;
const XATTR: u64 = 4;
const FILE_EXTENT: u64 = 8;
const DIR_RECORD: u64 = 9;
const INODE_VALUE: usize = 92;
const STREAM_FIELD: u8 = 8;
const UF_COMPRESSED: u32 = 0x20;
const EMBEDDED: u16 = 0x2;
const MAX_ENTRIES: usize = 1 << 18;
const MAX_NAME_BYTES: usize = 8 << 20;
const HAS_UNCOMPRESSED_SIZE: u64 = 0x40000;
const COMPRESSION_MAGIC: &[u8] = b"fpmc";
const TOO_MANY: &str = "APFS folder with too many entries";
const MAX_EXTENTS: usize = 1 << 20;

#[derive(Clone, Copy)]
pub struct Inode {
    /// The id the file's data is stored under.
    pub stream: u64,
    pub mode: u16,
    pub compressed: bool,
    pub size: u64,
}

#[derive(Clone, Copy)]
struct Compressed {
    /// The inode itself holds the size of the content.
    sized: bool,
}

pub struct Child {
    pub name: String,
    pub id: u64,
}

/// A piece of a file: `length` bytes at `offset`, stored from `block` on (0: a hole).
pub struct Extent {
    pub offset: u64,
    pub length: u64,
    pub block: u64,
}

impl Container {
    /// Every record of one object and type; `visit` gets key and value and returns `false` to stop.
    fn records(
        &mut self,
        fs: &Fs,
        id: u64,
        kind: u64,
        visit: &mut dyn FnMut(&[u8], &[u8]) -> Result<bool>,
    ) -> Result<()> {
        let order = |key: &[u8]| {
            let key = le64(key, 0)?;
            Ok((key & 0x0FFF_FFFF_FFFF_FFFF, key >> 60).cmp(&(id, kind)))
        };
        self.search(fs.tree, &mut Search { order: &order, visit })
    }

    pub fn inode(&mut self, fs: &Fs, id: u64) -> Result<Inode> {
        let mut found = None;
        self.records(fs, id, INODE, &mut |_, value| {
            found = Some(parse_inode(value)?);
            Ok(false)
        })?;
        let (mut inode, compressed) = found.ok_or(BAD)?;
        // without the inode's own figure, the header of the compression attribute has the size
        if compressed.is_some_and(|c| !c.sized)
            && let Some(header) = self.attribute(fs, id, "com.apple.decmpfs")?
            && header.get(..4) == Some(COMPRESSION_MAGIC)
        {
            inode.size = le64(&header, 8)?;
        }
        Ok(inode)
    }

    pub fn children(&mut self, fs: &Fs, folder: u64) -> Result<Vec<Child>> {
        let mut out = Vec::new();
        let hashed = fs.tree.hashed;
        let mut bytes = 0;
        self.records(fs, folder, DIR_RECORD, &mut |key, value| {
            let (at, length) =
                if hashed { (12, (le32(key, 8)? & 0x3FF) as usize) } else { (10, usize::from(le16(key, 8)?)) };
            let name = key.get(at..at + length).and_then(|n| n.strip_suffix(&[0])).ok_or(BAD)?;
            let name = String::from_utf8_lossy(name).into_owned();
            // a name that would be read as a path is not offered at all
            if !matches!(name.as_str(), "" | "." | "..") && !name.contains(['/', '\0']) {
                bytes += name.len();
                if out.len() >= MAX_ENTRIES || bytes > MAX_NAME_BYTES {
                    return Err(TOO_MANY);
                }
                out.try_reserve(1).map_err(|_| TOO_MANY)?;
                out.push(Child { name, id: le64(value, 0)? });
            }
            Ok(true)
        })?;
        Ok(out)
    }

    /// The content of an extended attribute stored in the tree itself (short ones, such as a link's target).
    pub fn attribute(&mut self, fs: &Fs, id: u64, wanted: &str) -> Result<Option<Vec<u8>>> {
        let mut found = None;
        self.records(fs, id, XATTR, &mut |key, value| {
            let length = usize::from(le16(key, 8)?);
            let name = key.get(10..10 + length).ok_or(BAD)?;
            if name.strip_suffix(&[0]) != Some(wanted.as_bytes()) {
                return Ok(true);
            }
            if le16(value, 0)? & EMBEDDED != 0 {
                let length = usize::from(le16(value, 2)?);
                found = Some(value.get(4..4 + length).ok_or(BAD)?.to_vec());
            }
            Ok(false)
        })?;
        Ok(found)
    }

    /// The extents of a data stream, in file order, each inside the container.
    pub fn extents(&mut self, fs: &Fs, stream: u64) -> Result<Vec<Extent>> {
        let (size, blocks) = (self.block_size as u64, self.blocks);
        let mut out: Vec<Extent> = Vec::new();
        self.records(fs, stream, FILE_EXTENT, &mut |key, value| {
            let offset = le64(key, 8)?;
            let length = le64(value, 0)? & 0x00FF_FFFF_FFFF_FFFF;
            let block = le64(value, 8)?;
            let inside = block == 0 || block.checked_add(length.div_ceil(size)).is_some_and(|end| end <= blocks);
            let ordered = out.last().is_none_or(|last| offset >= last.offset + last.length);
            if !inside || !ordered || offset.checked_add(length).is_none() || out.len() >= MAX_EXTENTS {
                return Err(BAD);
            }
            out.push(Extent { offset, length, block });
            Ok(true)
        })?;
        Ok(out)
    }
}

fn parse_inode(value: &[u8]) -> Result<(Inode, Option<Compressed>)> {
    let mode = le16(value, 80)?;
    let compressed = (le32(value, 68)? & UF_COMPRESSED != 0)
        .then_some(Compressed { sized: le64(value, 48)? & HAS_UNCOMPRESSED_SIZE != 0 });
    let size = if compressed.is_some_and(|c| c.sized) { le64(value, 84)? } else { stream_size(value)? };
    Ok((Inode { stream: le64(value, 8)?, mode, compressed: compressed.is_some(), size }, compressed))
}

/// The size in the data stream field among the extended fields; a file without one is empty.
fn stream_size(value: &[u8]) -> Result<u64> {
    if value.len() <= INODE_VALUE {
        return Ok(0);
    }
    let count = usize::from(le16(value, INODE_VALUE)?);
    let mut data = INODE_VALUE + 4 + 4 * count;
    for i in 0..count {
        let field = INODE_VALUE + 4 + 4 * i;
        let kind = *value.get(field).ok_or(BAD)?;
        let length = usize::from(le16(value, field + 2)?);
        if kind == STREAM_FIELD {
            return le64(value, data);
        }
        data += length.next_multiple_of(8);
    }
    Ok(0)
}
