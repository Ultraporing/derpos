//! Blocks that several files share (reflink): the reference count tree of a group. Giving back a shared block only
//! lowers its count; it is free when its last file gives it back.

use super::ag::Ag;
use super::btree::{self, Tree};
use super::{Txn, put32};
use crate::block::Result;
use crate::xfs::{BAD, be32};
use alloc::vec::Vec;

const OWN_REFC: u64 = -8i64 as u64;
/// Set in the start block of extents set aside for copy on write.
const STAGING: u32 = 1 << 31;

#[derive(Clone, Copy)]
struct Shared {
    start: u32,
    count: u32,
    owners: u32,
}

impl Shared {
    fn end(&self) -> u64 {
        self.start as u64 + self.count as u64
    }
}

pub struct Refcounts {
    records: Vec<Shared>,
    blocks: Vec<u32>,
    changed: bool,
}

impl Refcounts {
    pub fn tree_blocks(&self) -> &[u32] {
        &self.blocks
    }

    fn load(txn: &Txn, ag: &Ag) -> Result<Refcounts> {
        let (root, levels) = (be32(&ag.agf, 88)?, be32(&ag.agf, 92)?);
        let tree = btree::load(txn, ag.no, Tree::Refcount, root, levels)?;
        let mut records: Vec<Shared> = Vec::new();
        for record in tree.records.chunks(12) {
            let r = Shared { start: be32(record, 0)?, count: be32(record, 4)?, owners: be32(record, 8)? };
            let ordered = records.last().is_none_or(|last| last.end() <= r.start as u64);
            let inside = (r.start & !STAGING) as u64 + r.count as u64 <= ag.length as u64;
            if r.count == 0 || r.owners == 0 || !ordered || !inside {
                return Err("damaged XFS: bad reference count record");
            }
            records.push(r);
        }
        Ok(Refcounts { records, blocks: tree.blocks, changed: false })
    }

    /// One file gives up `start..start + count`: shared parts lose a count, the rest is returned to be freed.
    fn drop_one(&mut self, start: u32, count: u32) -> Vec<(u32, u32)> {
        let end = start as u64 + count as u64;
        let mut out: Vec<Shared> = Vec::with_capacity(self.records.len() + 2);
        let (mut free, mut at) = (Vec::new(), start as u64);
        for r in self.records.drain(..) {
            let (first, last) = (r.start as u64, r.end());
            if last <= start as u64 || first >= end {
                out.push(r);
                continue;
            }
            self.changed = true;
            let part = |from: u64, to: u64, owners| Shared { start: from as u32, count: (to - from) as u32, owners };
            if first < start as u64 {
                out.push(part(first, start as u64, r.owners));
            }
            let (from, to) = (first.max(start as u64), last.min(end));
            if r.owners == u32::MAX {
                // the true number of files is not known any more: the blocks are never given back
                if from > at {
                    free.push((at as u32, (from - at) as u32));
                }
                at = to;
                out.push(part(from, to, r.owners));
                if last > end {
                    out.push(part(end, last, r.owners));
                }
                continue;
            }
            if from > at {
                free.push((at as u32, (from - at) as u32));
            }
            at = to;
            // a count of one is not recorded: the block simply belongs to the one file left
            if r.owners > 2 {
                out.push(part(from, to, r.owners - 1));
            }
            if last > end {
                out.push(part(end, last, r.owners));
            }
        }
        if at < end {
            free.push((at as u32, (end - at) as u32));
        }
        // neighbours with the same count are one record
        out.dedup_by(|next, last| {
            let joins = last.end() == next.start as u64 && last.owners == next.owners;
            if joins {
                last.count += next.count;
            }
            joins
        });
        self.records = out;
        free
    }
}

impl Ag {
    /// Gives back the data blocks of one file; returns the pieces no other file holds.
    pub fn unshare(&mut self, txn: &Txn, start: u32, count: u32) -> Result<Vec<(u32, u32)>> {
        Ok(self.refcounts(txn)?.drop_one(start, count))
    }

    pub fn refcounts(&mut self, txn: &Txn) -> Result<&mut Refcounts> {
        if self.refcounts.is_none() {
            self.refcounts = Some(Refcounts::load(txn, self)?);
        }
        self.refcounts.as_mut().ok_or(BAD)
    }
}

/// Writes the reference count tree of a group; its blocks come from the free space.
pub fn finish(txn: &mut Txn, ag: &mut Ag) -> Result<()> {
    let Some(mut shared) = ag.refcounts.take() else { return Ok(()) };
    if !shared.changed {
        return Ok(());
    }
    let mut records = Vec::with_capacity(shared.records.len() * 12);
    for r in &shared.records {
        for field in [r.start, r.count, r.owners] {
            records.extend_from_slice(&field.to_be_bytes());
        }
    }
    let need = Tree::Refcount.blocks(txn.fs.block_size as usize, shared.records.len());
    while shared.blocks.len() < need {
        let (block, _) = ag.find(0, 1, 1).ok_or("XFS: no space left for the reference counts")?;
        ag.take(block, 1, OWN_REFC, 0)?;
        shared.blocks.push(block);
    }
    for block in shared.blocks.split_off(need) {
        ag.unmap(block, 1, OWN_REFC, 0)?;
        ag.release(block, 1)?;
    }
    let (root, levels) = btree::build(txn, ag.no, Tree::Refcount, &records, &shared.blocks)?;
    put32(&mut ag.agf, 84, need as u32);
    put32(&mut ag.agf, 88, root);
    put32(&mut ag.agf, 92, levels);
    ag.changed = true;
    Ok(())
}

pub fn selftest() -> bool {
    let record = |start, count, owners| Shared { start, count, owners };
    let mut shared =
        Refcounts { records: alloc::vec![record(10, 10, 2), record(30, 5, 3)], blocks: Vec::new(), changed: false };
    // blocks 8..25: only 8..10 and 20..25 have no other file
    let free = shared.drop_one(8, 17);
    // from three files to two: one record with its neighbour of the same count
    let other = shared.drop_one(30, 5);
    let rest: Vec<(u32, u32, u32)> = shared.records.iter().map(|r| (r.start, r.count, r.owners)).collect();
    let mut full = Refcounts { records: alloc::vec![record(10, 10, u32::MAX)], blocks: Vec::new(), changed: false };
    let beside = full.drop_one(12, 10);
    let stays = full.records.iter().map(|r| r.count).sum::<u32>() == 10 && full.records[0].owners == u32::MAX;
    free == [(8, 2), (20, 5)] && other.is_empty() && rest == [(30, 5, 2)] && beside == [(20, 2)] && stays
}
