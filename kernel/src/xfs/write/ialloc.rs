//! Inodes: the inode trees of a group, taking a free inode (with a new chunk of 64 if none is free) and giving one back.

use super::ag::{Ag, OWN_INOBT, OWN_INODES};
use super::btree::{self, Tree};
use super::{Txn, put16, put32, put64, stamp, verify};
use crate::block::Result;
use crate::xfs::{BAD, be16, be32};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

const PER_CHUNK: u32 = 64;

#[derive(Clone, Copy)]
pub struct Chunk {
    /// One bit for four inodes that have no blocks (sparse chunks).
    holes: u16,
    count: u8,
    free_count: u32,
    free: u64,
}

impl Chunk {
    fn hole(&self, slot: u32) -> bool {
        self.holes >> (slot / 4) & 1 != 0
    }
}

pub struct Inodes {
    /// The inode header of the group as it was.
    agi: Vec<u8>,
    /// Chunks by the number of their first inode within the group.
    chunks: BTreeMap<u32, Chunk>,
    /// The blocks of the tree of all chunks and of the tree of chunks with free inodes.
    tree_blocks: [Vec<u32>; 2],
    changed: bool,
}

impl Inodes {
    fn load(txn: &Txn, no: u64) -> Result<Inodes> {
        let sector = txn.geo.sector;
        let agi = txn.read(txn.position(no, 0)? + 2 * sector as u64, sector)?;
        if &agi[0..4] != b"XAGI" || be32(&agi, 8)? as u64 != no || agi[296..312] != txn.geo.uuid {
            return Err("damaged XFS: bad inode header");
        }
        verify(&agi, 312)?;
        let tree = btree::load(txn, no, Tree::Inodes, be32(&agi, 20)?, be32(&agi, 24)?)?;
        let mut free_blocks = Vec::new();
        if txn.geo.finobt {
            free_blocks = btree::load(txn, no, Tree::FreeInodes, be32(&agi, 328)?, be32(&agi, 332)?)?.blocks;
        }
        let mut chunks = BTreeMap::new();
        let limit = txn.fs.ag_blocks << txn.fs.inop_blk_log;
        for record in tree.records.chunks(16) {
            let start = be32(record, 0)?;
            let mut chunk = Chunk { holes: 0, count: 64, free_count: 0, free: crate::xfs::be64(record, 8)? };
            if txn.geo.sparse {
                (chunk.holes, chunk.count, chunk.free_count) = (be16(record, 4)?, record[6], record[7] as u32);
            } else {
                chunk.free_count = be32(record, 4)?;
            }
            let real = (0..PER_CHUNK).filter(|&s| !chunk.hole(s) && chunk.free >> s & 1 != 0).count();
            if start as u64 + PER_CHUNK as u64 > limit || real != chunk.free_count as usize {
                return Err("damaged XFS: bad inode record");
            }
            chunks.insert(start, chunk);
        }
        Ok(Inodes { agi, chunks, tree_blocks: [tree.blocks, free_blocks], changed: false })
    }

    pub fn tree_blocks(&self) -> impl Iterator<Item = &u32> {
        self.tree_blocks.iter().flatten()
    }

    /// Is a block of `start..end` one that holds inodes? `per_log`: inodes per block, as a power of two.
    pub fn in_chunks(&self, per_log: u32, start: u32, end: u64) -> bool {
        let (first, limit) = ((start as u64) << per_log, end << per_log);
        let from = first.saturating_sub(PER_CHUNK as u64 - 1).min(u32::MAX as u64) as u32;
        self.chunks.range(from..).take_while(|(at, _)| (**at as u64) < limit).any(|(&at, chunk)| {
            (0..PER_CHUNK).any(|slot| !chunk.hole(slot) && (first..limit).contains(&(at as u64 + slot as u64)))
        })
    }

    fn records(&self, sparse: bool, only_free: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for (start, chunk) in self.chunks.iter().filter(|(_, c)| !only_free || c.free_count > 0) {
            out.extend_from_slice(&start.to_be_bytes());
            if sparse {
                out.extend_from_slice(&chunk.holes.to_be_bytes());
                out.extend_from_slice(&[chunk.count, chunk.free_count as u8]);
            } else {
                out.extend_from_slice(&chunk.free_count.to_be_bytes());
            }
            out.extend_from_slice(&chunk.free.to_be_bytes());
        }
        out
    }
}

impl Ag {
    pub fn inodes(&mut self, txn: &Txn) -> Result<&mut Inodes> {
        if self.inodes.is_none() {
            self.inodes = Some(Inodes::load(txn, self.no)?);
        }
        self.inodes.as_mut().ok_or(BAD)
    }
}

/// A free inode as mkfs and Linux write it.
fn empty_inode(txn: &Txn, number: u64) -> Vec<u8> {
    let mut raw = alloc::vec![0u8; txn.fs.inode_size];
    put16(&mut raw, 0, 0x494E);
    raw[4] = 3;
    put32(&mut raw, 96, u32::MAX);
    put64(&mut raw, 152, number);
    raw[160..176].copy_from_slice(&txn.geo.uuid);
    stamp(&mut raw, 100);
    raw
}

impl Txn<'_> {
    fn inodes(&mut self, no: u64) -> Result<&mut Inodes> {
        self.ag(no)?;
        let mut ag = self.ags.remove(&no).ok_or(BAD)?;
        let loaded = ag.inodes(self).map(|_| ());
        self.ags.insert(no, ag);
        loaded?;
        self.ag(no)?.inodes.as_mut().ok_or(BAD)
    }

    fn inode_number(&self, ag: u64, in_group: u32) -> u64 {
        ag << (self.fs.ag_blk_log + self.fs.inop_blk_log) | in_group as u64
    }

    /// Takes the first free inode of the group, if it has one.
    fn take_free(&mut self, no: u64) -> Result<Option<u64>> {
        let inodes = self.inodes(no)?;
        let Some((&start, chunk)) = inodes.chunks.iter_mut().find(|(_, c)| c.free_count > 0) else { return Ok(None) };
        let slot = (0..PER_CHUNK).find(|&s| !chunk.hole(s) && chunk.free >> s & 1 != 0).ok_or(BAD)?;
        chunk.free &= !(1 << slot);
        chunk.free_count -= 1;
        inodes.changed = true;
        self.inodes_free -= 1;
        Ok(Some(self.inode_number(no, start + slot)))
    }

    /// Makes a new chunk of 64 free inodes in the group; false if there is no room.
    fn new_chunk(&mut self, no: u64) -> Result<bool> {
        let per_block = 1u32 << self.fs.inop_blk_log;
        let (blocks, align) = (PER_CHUNK.div_ceil(per_block), self.geo.inode_align);
        self.inodes(no)?;
        let ag = self.ag(no)?;
        if ag.free_blocks < ag.length as u64 / 32 + 16 + blocks as u64 {
            return Ok(false);
        }
        let Some((start, _)) = ag.find(0, blocks, align) else { return Ok(false) };
        ag.take(start, blocks, OWN_INODES, 0)?;
        let first = start << self.fs.inop_blk_log;
        let size = self.fs.inode_size;
        let mut data = Vec::with_capacity(PER_CHUNK as usize * size);
        for i in 0..PER_CHUNK {
            data.extend_from_slice(&empty_inode(self, self.inode_number(no, first + i)));
        }
        self.write_new(self.position(no, start)?, data);
        let chunk = Chunk { holes: 0, count: PER_CHUNK as u8, free_count: PER_CHUNK, free: u64::MAX };
        let inodes = self.inodes(no)?;
        if inodes.chunks.insert(first, chunk).is_some() {
            return Err("damaged XFS: an inode chunk in free space");
        }
        let count = be32(&inodes.agi, 16)?.checked_add(PER_CHUNK).ok_or(BAD)?;
        put32(&mut inodes.agi, 16, count);
        put32(&mut inodes.agi, 32, first); // the chunk made last
        inodes.changed = true;
        self.inodes_added += PER_CHUNK as i64;
        self.inodes_free += PER_CHUNK as i64;
        Ok(true)
    }

    /// Allocates an inode, preferably in the group of `near` (an inode number).
    pub fn alloc_inode(&mut self, near: u64) -> Result<u64> {
        let count = self.fs.ag_count;
        let first = near >> (self.fs.ag_blk_log + self.fs.inop_blk_log);
        for i in 0..count {
            if let Some(number) = self.take_free((first + i) % count)? {
                return Ok(number);
            }
        }
        for i in 0..count {
            let no = (first + i) % count;
            if self.new_chunk(no)? {
                return self.take_free(no)?.ok_or(BAD);
            }
        }
        Err("XFS: no space left for another inode")
    }

    /// Marks an inode free again. Its chunk stays.
    pub fn free_inode(&mut self, number: u64) -> Result<()> {
        let no = number >> (self.fs.ag_blk_log + self.fs.inop_blk_log);
        let in_group = (number & ((1 << (self.fs.ag_blk_log + self.fs.inop_blk_log)) - 1)) as u32;
        let inodes = self.inodes(no)?;
        let (&start, chunk) = inodes.chunks.range_mut(..=in_group).next_back().ok_or(BAD)?;
        let slot = in_group - start;
        if slot >= PER_CHUNK || chunk.hole(slot) || chunk.free >> slot & 1 != 0 {
            return Err("damaged XFS: the inode was not in use");
        }
        chunk.free |= 1 << slot;
        chunk.free_count += 1;
        inodes.changed = true;
        self.inodes_free += 1;
        Ok(())
    }
}

/// Writes the inode trees and header of a group. Their blocks come from the free space.
pub fn finish(txn: &mut Txn, ag: &mut Ag) -> Result<()> {
    let Some(mut inodes) = ag.inodes.take() else { return Ok(()) };
    if !inodes.changed {
        return Ok(());
    }
    let size = txn.fs.block_size as usize;
    let mut agi = core::mem::take(&mut inodes.agi);
    let lists = [(Tree::Inodes, false, 20, 24, 336), (Tree::FreeInodes, true, 328, 332, 340)];
    for (i, (tree, only_free, root_at, level_at, blocks_at)) in lists.into_iter().enumerate() {
        if only_free && !txn.geo.finobt {
            continue;
        }
        let records = inodes.records(txn.geo.sparse, only_free);
        let need = tree.blocks(size, records.len() / tree.record());
        let blocks = &mut inodes.tree_blocks[i];
        while blocks.len() < need {
            let (block, _) = ag.find(0, 1, 1).ok_or("XFS: no space left for the inode trees")?;
            ag.take(block, 1, OWN_INOBT, 0)?;
            blocks.push(block);
        }
        for block in blocks.split_off(need) {
            ag.unmap(block, 1, OWN_INOBT, 0)?;
            ag.release(block, 1)?;
        }
        let (root, levels) = btree::build(txn, ag.no, tree, &records, blocks)?;
        put32(&mut agi, root_at, root);
        put32(&mut agi, level_at, levels);
        if txn.geo.inobtcount {
            put32(&mut agi, blocks_at, need as u32);
        }
    }
    let free: u32 = inodes.chunks.values().map(|c| c.free_count).sum();
    put32(&mut agi, 28, free);
    stamp(&mut agi, 312);
    let position = txn.position(ag.no, 0)? + 2 * txn.geo.sector as u64;
    txn.stage(position, agi);
    Ok(())
}
