//! What a file gives back must be only the file's: a damaged extent list could name the log, a tree, the free list or
//! inodes, and freeing those would hand them out to the next file.

use super::Txn;
use super::ag::Ag;
use crate::block::Result;

/// Do the blocks of a group reach into the log?
pub fn in_log(txn: &Txn, no: u64, start: u32, count: u32) -> bool {
    let geo = txn.geo;
    let (ag, first) = (geo.log_start >> txn.fs.ag_blk_log, geo.log_start & ((1 << txn.fs.ag_blk_log) - 1));
    ag == no && (start as u64) < first + geo.log_blocks as u64 && first < start as u64 + count as u64
}

/// Refuses `start..start + count` of the group if any of it is part of the volume's own structures.
pub fn check(txn: &mut Txn, ag: &mut Ag, start: u32, count: u32) -> Result<()> {
    const REFUSED: &str = "damaged XFS: a file claims blocks of the file system itself";
    let end = start as u64 + count as u64;
    let inside = |&block: &u32| (start as u64..end).contains(&(block as u64));
    let trees = ag.tree_blocks.iter().flatten().chain(&ag.agfl).any(inside);
    if trees || in_log(txn, ag.no, start, count) {
        return Err(REFUSED);
    }
    if txn.geo.reflink && ag.refcounts(txn)?.tree_blocks().iter().any(inside) {
        return Err(REFUSED);
    }
    let per_log = txn.fs.inop_blk_log;
    let inodes = ag.inodes(txn)?;
    if inodes.tree_blocks().any(inside) || inodes.in_chunks(per_log, start, end) {
        return Err(REFUSED);
    }
    Ok(())
}
