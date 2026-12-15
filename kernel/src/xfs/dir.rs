//! Directories: short form in the inode, block, leaf and node directories.

use super::{BAD, Inode, MAX_DIR_BYTES, Xfs, be16, be32, be64};
use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;

impl Xfs {
    /// Names and inode numbers in a directory.
    pub(super) fn entries(&self, directory: &Inode) -> Result<Vec<(String, u64)>> {
        let mut out = Vec::new();
        if directory.format == 1 {
            let d = &directory.fork;
            let (count, wide) = (*d.first().ok_or(BAD)? as usize, *d.get(1).ok_or(BAD)? as usize);
            let width = if wide > 0 { 8 } else { 4 };
            let mut at = 2 + width; // the parent
            let count = if wide > 0 { wide } else { count };
            for _ in 0..count {
                let length = *d.get(at).ok_or(BAD)? as usize;
                at += 3; // length and offset
                let name = d.get(at..at + length).ok_or(BAD)?;
                at += length + self.ftype as usize;
                let number = if width == 8 { be64(d, at)? } else { be32(d, at)? as u64 };
                at += width;
                out.push((String::from_utf8_lossy(name).into_owned(), number));
            }
            return Ok(out);
        }
        // the data blocks lie below 32 GiB in the file; leaf and node blocks above
        let limit = (1u64 << 35) / self.block_size;
        let directory_size = {
            let mut max_end = 0;
            for e in self.extent_list(directory)? {
                if e.start < limit {
                    max_end = max_end.max(e.start.saturating_add(e.count).saturating_mul(self.block_size));
                }
            }
            max_end
        };
        if directory_size > MAX_DIR_BYTES {
            return Err("XFS directory too big");
        }
        let probe = Inode {
            number: directory.number,
            mode: directory.mode,
            size: directory_size,
            format: directory.format,
            extents: directory.extents,
            fork: directory.fork.clone(),
        };
        let data = self.content(&probe, MAX_DIR_BYTES, limit)?;
        let unit = (self.block_size << self.dir_blk_log) as usize;
        for block in data.chunks(unit) {
            let magic = be32(block, 0).unwrap_or(0);
            let (header, end) = match magic {
                0x58443242 => (16, None), // XD2B: block directory (v4)
                0x58444233 => (64, None), // XDB3 (v5)
                0x58443244 | 0x58444433 => (if magic == 0x58443244 { 16 } else { 64 }, Some(block.len())), // XD2D, XDD3: data block
                _ => continue,
            };
            let end = match end {
                Some(e) => e,
                None => {
                    let tail = block.len().checked_sub(8).ok_or(BAD)?;
                    let entries = be32(block, tail)? as usize;
                    tail.checked_sub(entries * 8).ok_or(BAD)?
                }
            };
            let mut at = header;
            while at + 8 <= end {
                if be16(block, at)? == 0xFFFF {
                    let length = be16(block, at + 2)? as usize;
                    if length < 8 || length % 8 != 0 {
                        return Err(BAD);
                    }
                    at += length;
                    continue;
                }
                let number = be64(block, at)?;
                let name_length = *block.get(at + 8).ok_or(BAD)? as usize;
                let name = block.get(at + 9..at + 9 + name_length).ok_or(BAD)?;
                out.push((String::from_utf8_lossy(name).into_owned(), number));
                at += (8 + 1 + name_length + self.ftype as usize + 2).next_multiple_of(8);
            }
        }
        out.retain(|(name, _)| name != "." && name != "..");
        Ok(out)
    }
}
