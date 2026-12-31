//! Where a file's extents are kept: in the inode while they fit, else in leaf blocks of an extent B+tree whose root
//! is in the inode (one level: about 5000 extents).

use super::ag::BMBT_BLOCK;
use super::inode::{BTREE, Dinode};
use super::{Txn, put16, put32, put64, stamp};
use crate::block::Result;
use crate::xfs::{BAD, Extent, be32};
use alloc::vec::Vec;

const MAGIC: u32 = u32::from_be_bytes(*b"BMA3");
const HEADER: usize = 72;

/// An extent as it is on disk.
pub fn record(e: &Extent) -> [u8; 16] {
    let high = (e.unwritten as u64) << 63 | e.start << 9 | e.block >> 43;
    let low = e.block << 21 | e.count;
    (((high as u128) << 64) | low as u128).to_be_bytes()
}

impl Txn<'_> {
    /// Writes the extents (sorted by file block) of the data fork, taking over the blocks `old` of a former tree.
    /// Returns how many blocks the tree takes now.
    pub fn store_extents(&mut self, inode: &mut Dinode, list: &[Extent], old: &[u64]) -> Result<u64> {
        let fork = inode.data_fork();
        let size = self.fs.block_size as usize;
        let per_leaf = (size - HEADER) / 16;
        let roots = fork.len().saturating_sub(4) / 16;
        let leaves = if list.len() * 16 <= fork.len() { 0 } else { list.len().div_ceil(per_leaf) };
        if leaves > roots {
            // attributes in the inode leave the root of the tree less room, down to three leaves
            return Err(match inode.attr_fork().is_empty() {
                true => "XFS: the free space is too fragmented for this file or folder",
                false => "XFS: the file or folder has too many extents for the room its names and attributes leave",
            });
        }
        let mut blocks: Vec<u64> = old.iter().copied().take(leaves).collect();
        let mut near = (inode.number >> self.fs.inop_blk_log) >> self.fs.ag_blk_log << self.fs.ag_blk_log;
        while blocks.len() < leaves {
            let (block, _) = self.alloc(near, 1, inode.number, BMBT_BLOCK)?;
            blocks.push(block);
            near = block + 1;
        }
        for &block in old.iter().skip(leaves) {
            self.free(block, 1, inode.number, BMBT_BLOCK)?;
        }
        if leaves == 0 {
            inode.set_extents(list)?;
            return Ok(0);
        }
        let mut root = alloc::vec![0u8; fork.len()];
        put16(&mut root, 0, 1);
        put16(&mut root, 2, leaves as u16);
        let mut next = 0;
        for (i, &fsblock) in blocks.iter().enumerate() {
            let take = list.len() / leaves + usize::from(i < list.len() % leaves);
            let mine = list.get(next..next + take).ok_or(BAD)?;
            next += take;
            put64(&mut root, 4 + i * 8, mine[0].start);
            put64(&mut root, 4 + roots * 8 + i * 8, fsblock);
            let position = self.fs.block_offset(fsblock)?;
            let before = self.read(position, size)?;
            let mut data = alloc::vec![0u8; size];
            put32(&mut data, 0, MAGIC);
            put16(&mut data, 6, take as u16);
            put64(&mut data, 8, if i == 0 { u64::MAX } else { blocks[i - 1] });
            put64(&mut data, 16, blocks.get(i + 1).copied().unwrap_or(u64::MAX));
            put64(&mut data, 24, position / 512);
            if be32(&before, 0)? == MAGIC {
                data[32..40].copy_from_slice(&before[32..40]); // the log position of the last change
            }
            data[40..56].copy_from_slice(&self.geo.uuid);
            put64(&mut data, 56, inode.number);
            for (j, e) in mine.iter().enumerate() {
                data[HEADER + j * 16..HEADER + j * 16 + 16].copy_from_slice(&record(e));
            }
            stamp(&mut data, 64);
            self.stage(position, data);
        }
        inode.set_root(&root, BTREE, list.len() as u64);
        Ok(leaves as u64)
    }
}
