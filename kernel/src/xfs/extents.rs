//! The extents of a file: inline list or B+tree fork, and the data they hold.

use super::{BAD, Extent, Inode, Xfs, be16, be32, be64};
use crate::block::Result;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// Where the blocks of an extent tree come from: the disk, or a change that has not reached it yet.
pub(super) type TreeReader<'a> = &'a dyn Fn(u64) -> Result<Vec<u8>>;

impl Xfs {
    fn decode_extent(record: &[u8]) -> Result<Extent> {
        let (hi, lo) = (be64(record, 0)?, be64(record, 8)?);
        Ok(Extent {
            unwritten: hi >> 63 != 0,
            start: (hi >> 9) & ((1u64 << 54) - 1),
            block: ((hi & 0x1FF) << 43) | (lo >> 21),
            count: lo & 0x1F_FFFF,
        })
    }

    /// The extent list of a file, whatever the format of its fork.
    pub(super) fn extent_list(&self, inode: &Inode) -> Result<Vec<Extent>> {
        self.extent_list_from(inode, &|fsblock| self.block(fsblock))
    }

    pub(super) fn extent_list_from(&self, inode: &Inode, read: TreeReader) -> Result<Vec<Extent>> {
        let mut list = Vec::new();
        match inode.format {
            2 => {
                if inode.extents > 1 << 20 || inode.extents as usize * 16 > inode.fork.len() {
                    return Err(BAD);
                }
                for i in 0..inode.extents as usize {
                    list.push(Self::decode_extent(&inode.fork[i * 16..])?);
                }
            }
            3 => {
                let fork = &inode.fork;
                let (level, count) = (be16(fork, 0)? as u32, be16(fork, 2)? as usize);
                let max = (fork.len().saturating_sub(4)) / 16;
                if count > max {
                    return Err(BAD);
                }
                let mut pointers = Vec::new();
                for i in 0..count {
                    pointers.push(be64(fork, 4 + max * 8 + i * 8)?);
                }
                self.collect(read, level, &pointers, &mut list, &mut BTreeSet::new())?;
            }
            _ => return Err("unsupported XFS fork format"),
        }
        // an extent stays inside one allocation group and inside the file's block numbers
        for e in &list {
            self.block_offset(e.block)?;
            let inside = (e.block & ((1u64 << self.ag_blk_log) - 1)).checked_add(e.count);
            if inside.is_none_or(|end| end > self.ag_blocks) || e.start.checked_add(e.count).is_none() {
                return Err(BAD);
            }
        }
        list.sort_by_key(|e| e.start);
        // one file block in two extents: listing the same data over and over could take without end
        if list.windows(2).any(|w| w[0].start + w[0].count > w[1].start) {
            return Err("damaged XFS: extents of a file overlap");
        }
        Ok(list)
    }

    /// Walks the B+tree blocks below `pointers` (blocks at `level`) and gathers the extents. No block is read twice:
    /// pointers that lead to one block again and again would be read without end.
    fn collect(
        &self,
        read: TreeReader,
        level: u32,
        pointers: &[u64],
        list: &mut Vec<Extent>,
        seen: &mut BTreeSet<u64>,
    ) -> Result<()> {
        // a level never exceeds 8 in a sound tree; it falls by one at each step
        if level > 8 {
            return Err(BAD);
        }
        for &fsblock in pointers {
            if list.len() > 1 << 20 || seen.len() >= 1 << 16 || !seen.insert(fsblock) {
                return Err("damaged XFS: the extent tree loops or is too big");
            }
            let block = read(fsblock)?;
            let magic = be32(&block, 0)?;
            if magic != 0x424D4150 && magic != 0x424D4133 {
                return Err("damaged XFS: bad B+tree block");
            }
            let header = if self.v5 { 72 } else { 24 };
            let (node_level, count) = (be16(&block, 4)? as u32, be16(&block, 6)? as usize);
            if level == 0 || node_level != level - 1 {
                return Err(BAD);
            }
            if node_level == 0 {
                if header + count * 16 > block.len() {
                    return Err(BAD);
                }
                for i in 0..count {
                    list.push(Self::decode_extent(&block[header + i * 16..])?);
                }
            } else {
                let max = (block.len() - header) / 16;
                if count > max {
                    return Err(BAD);
                }
                let mut next = Vec::new();
                for i in 0..count {
                    next.push(be64(&block, header + max * 8 + i * 8)?);
                }
                self.collect(read, node_level, &next, list, seen)?;
            }
        }
        Ok(())
    }

    /// The data of a file or directory: holes and unwritten extents read as zeros.
    /// Only logical blocks below `limit_block` (the data part of a directory) are read.
    pub(super) fn content(&self, inode: &Inode, max: u64, limit_block: u64) -> Result<Vec<u8>> {
        if inode.format == 1 {
            return crate::mem::copy(inode.fork.get(..(inode.size as usize).min(inode.fork.len())).ok_or(BAD)?);
        }
        let size = inode.size.min(max);
        let mut out = crate::mem::file_buffer(size as usize)?;
        for e in self.extent_list(inode)? {
            if e.unwritten || e.start >= limit_block {
                continue;
            }
            let start = e.start.checked_mul(self.block_size).ok_or(BAD)?;
            if start >= size {
                continue;
            }
            let length = (e.count * self.block_size).min(size - start);
            let mut chunk = crate::mem::file_buffer(length as usize)?;
            // an extent does not cross an allocation group
            self.read_raw(self.block_offset(e.block)?, &mut chunk)?;
            out[start as usize..(start + length) as usize].copy_from_slice(&chunk);
        }
        Ok(out)
    }
}

impl Xfs {
    /// The blocks of a fork's extent tree (not the data).
    pub(super) fn tree_blocks(&self, inode: &Inode, read: TreeReader, out: &mut Vec<u64>) -> Result<()> {
        let fork = &inode.fork;
        let (level, count) = (be16(fork, 0)?, be16(fork, 2)? as usize);
        let max = fork.len().saturating_sub(4) / 16;
        if count > max || level == 0 || level > 8 {
            return Err(BAD);
        }
        let mut pending = Vec::new();
        for i in 0..count {
            pending.push((be64(fork, 4 + max * 8 + i * 8)?, level - 1));
        }
        while let Some((fsblock, level)) = pending.pop() {
            if out.len() >= 1 << 12 || out.contains(&fsblock) {
                return Err("damaged XFS: the extent tree loops or is too big");
            }
            out.push(fsblock);
            let block = read(fsblock)?;
            if be32(&block, 0)? != 0x424D4133 || be16(&block, 4)? != level {
                return Err("damaged XFS: bad B+tree block");
            }
            if level > 0 {
                let (count, max) = (be16(&block, 6)? as usize, (block.len() - 72) / 16);
                if count > max {
                    return Err(BAD);
                }
                for i in 0..count {
                    pending.push((be64(&block, 72 + max * 8 + i * 8)?, level - 1));
                }
            }
        }
        Ok(())
    }
}
