//! The end of a transaction for each touched allocation group: freed blocks go back, the trees are written from their
//! records, the free list is filled up or emptied to match, and the group headers are stamped.

use super::ag::{AGFL_HEADER, ATTR_FORK, Ag, BMBT_BLOCK, OWN_AG, is_inode};
use super::btree::{self, Tree};
use super::{Txn, put32, put64, stamp};
use crate::block::Result;
use crate::xfs::{BAD, be32};
use alloc::vec::Vec;

/// The free list is kept between these lengths.
const LIST_MIN: usize = 6;
const LIST_MAX: usize = 32;

pub fn finish(txn: &mut Txn) -> Result<()> {
    for freed in core::mem::take(&mut txn.freed) {
        let (no, block) = (freed.fsblock >> txn.fs.ag_blk_log, freed.fsblock & ((1 << txn.fs.ag_blk_log) - 1));
        txn.ag(no)?;
        let mut ag = txn.ags.remove(&no).ok_or(BAD)?;
        ag.unmap(block as u32, freed.count, freed.owner, freed.offset)?;
        let data = is_inode(freed.owner) && freed.offset & (ATTR_FORK | BMBT_BLOCK) == 0;
        let pieces = if txn.geo.reflink && data {
            ag.unshare(txn, block as u32, freed.count)?
        } else {
            alloc::vec![(block as u32, freed.count)]
        };
        for (start, count) in pieces {
            super::guard::check(txn, &mut ag, start, count)?;
            ag.release(start, count)?;
        }
        txn.ags.insert(no, ag);
    }
    for no in txn.ags.keys().copied().collect::<Vec<_>>() {
        let mut ag = txn.ags.remove(&no).ok_or(BAD)?;
        if ag.inodes.is_some() {
            super::ialloc::finish(txn, &mut ag)?;
        }
        super::refcount::finish(txn, &mut ag)?;
        if ag.changed {
            free_space(txn, &mut ag)?;
        }
    }
    Ok(())
}

fn pair(a: u32, b: u32) -> [u8; 8] {
    ((a as u64) << 32 | b as u64).to_be_bytes()
}

/// The records of the three trees as they are now.
fn records(ag: &Ag) -> [Vec<u8>; 3] {
    let by_block = ag.free.iter().flat_map(|(&s, &c)| pair(s, c)).collect();
    let mut sizes: Vec<(u32, u32)> = ag.free.iter().map(|(&s, &c)| (c, s)).collect();
    sizes.sort_unstable();
    let by_size = sizes.into_iter().flat_map(|(c, s)| pair(s, c)).collect();
    let mut rmap = Vec::new();
    for r in ag.rmap.iter().flatten() {
        rmap.extend_from_slice(&pair(r.start, r.count));
        rmap.extend_from_slice(&r.owner.to_be_bytes());
        rmap.extend_from_slice(&r.offset.to_be_bytes());
    }
    [by_block, by_size, rmap]
}

/// The old blocks each tree keeps: its first ones that are still in the pool, as many as it needs.
fn kept(ag: &Ag, need: &[usize; 3], pool: &[u32]) -> [Vec<u32>; 3] {
    core::array::from_fn(|i| ag.tree_blocks[i].iter().copied().filter(|b| pool.contains(b)).take(need[i]).collect())
}

/// Moves blocks between the free space and the free list until the trees fit and the list has a sensible length.
/// Returns how many blocks each tree takes; `pool` holds all blocks of the trees and the list.
fn balance(txn: &Txn, ag: &mut Ag, pool: &mut Vec<u32>) -> Result<[usize; 3]> {
    let size = txn.fs.block_size as usize;
    let trees = [Tree::ByBlock, Tree::BySize, Tree::Rmap];
    let max = LIST_MAX.min((txn.geo.sector - AGFL_HEADER) / 4);
    for _ in 0..1000 {
        let counts = [ag.free.len(), ag.free.len(), ag.rmap.as_ref().map_or(0, Vec::len)];
        let mut need = [0; 3];
        for i in 0..3 {
            if i < 2 || ag.rmap.is_some() {
                need[i] = trees[i].blocks(size, counts[i]);
            }
        }
        let used: usize = need.iter().sum();
        if pool.len() < used + LIST_MIN {
            match ag.find(0, 1, 1) {
                Some((block, _)) => {
                    ag.take(block, 1, OWN_AG, 0)?;
                    pool.push(block);
                    continue;
                }
                None if pool.len() >= used => return Ok(need),
                None => return Err("XFS: no space left for the free space trees"),
            }
        }
        if pool.len() > used + max {
            // never a block that a tree stays in: it would be free and a root at once
            let kept = kept(ag, &need, pool);
            let at = pool.iter().rposition(|b| !kept.iter().any(|mine| mine.contains(b))).ok_or(BAD)?;
            let block = pool.remove(at);
            ag.unmap(block, 1, OWN_AG, 0)?;
            ag.release(block, 1)?;
            continue;
        }
        return Ok(need);
    }
    Err("XFS: the free space trees do not settle")
}

fn free_space(txn: &mut Txn, ag: &mut Ag) -> Result<()> {
    let trees_of = |blocks: &[Vec<u32>; 3]| blocks.iter().map(|b| b.len().saturating_sub(1) as u64).sum::<u64>();
    let before = Ag::counted_free(be32(&ag.agf, 52)? as u64, be32(&ag.agf, 48)? as u64, be32(&ag.agf, 60)? as u64);
    // the old tree blocks first, so that trees of unchanged size stay where they are
    let mut pool: Vec<u32> = ag.tree_blocks.concat();
    pool.extend_from_slice(&ag.agfl);
    let need = balance(txn, ag, &mut pool)?;
    let records = records(ag);
    let mut roots = [(0, 0); 3];
    // each tree keeps its own old blocks; what is missing comes from the others' surplus and the list
    let mut blocks = kept(ag, &need, &pool);
    let mut spare = Vec::new();
    spare.extend(pool.iter().copied().filter(|b| !blocks.iter().any(|mine| mine.contains(b))));
    spare.reverse();
    for i in 0..3 {
        while blocks[i].len() < need[i] {
            blocks[i].push(spare.pop().ok_or(BAD)?);
        }
    }
    for (i, tree) in [Tree::ByBlock, Tree::BySize, Tree::Rmap].into_iter().enumerate() {
        if need[i] > 0 {
            roots[i] = btree::build(txn, ag.no, tree, &records[i], &blocks[i])?;
        }
    }
    let list: Vec<u32> = spare.into_iter().rev().collect();
    let sector = txn.geo.sector;
    let base = txn.position(ag.no, 0)?;
    let size = (sector - AGFL_HEADER) / 4;
    let mut agfl = txn.read(base + 3 * sector as u64, sector)?;
    agfl[AGFL_HEADER..].fill(0xFF);
    for (i, block) in list.iter().enumerate() {
        put32(&mut agfl, AGFL_HEADER + i * 4, *block);
    }
    stamp(&mut agfl, 32);
    txn.stage(base + 3 * sector as u64, agfl);

    let mut agf = ag.agf.clone();
    put32(&mut agf, 16, roots[0].0);
    put32(&mut agf, 28, roots[0].1);
    put32(&mut agf, 20, roots[1].0);
    put32(&mut agf, 32, roots[1].1);
    if ag.rmap.is_some() {
        put32(&mut agf, 24, roots[2].0);
        put32(&mut agf, 36, roots[2].1);
        put32(&mut agf, 80, blocks[2].len() as u32);
    }
    put32(&mut agf, 40, 0);
    put32(&mut agf, 44, list.len().checked_sub(1).unwrap_or(size - 1) as u32);
    put32(&mut agf, 48, list.len() as u32);
    put32(&mut agf, 52, ag.free_blocks as u32);
    put32(&mut agf, 56, ag.free.values().copied().max().unwrap_or(0));
    put32(&mut agf, 60, trees_of(&blocks) as u32);
    let after = Ag::counted_free(ag.free_blocks, list.len() as u64, trees_of(&blocks));
    txn.blocks_free += after as i64 - before as i64;
    // the sequence number of changes is left to Linux; only the checksum is new
    put64(&mut agf, 208, crate::xfs::be64(&ag.agf, 208)?);
    stamp(&mut agf, 216);
    txn.stage(base + sector as u64, agf);
    Ok(())
}
