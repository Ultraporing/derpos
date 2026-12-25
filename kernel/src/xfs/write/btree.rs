//! The per-group B+trees. A tree is read into its records and written anew from them: the leaves are filled evenly
//! (never below half), so no splitting or merging is needed, and unchanged blocks cost nothing.

use super::{Txn, put16, put32, put64, stamp, verify};
use crate::block::Result;
use crate::xfs::{BAD, be16, be32};
use alloc::vec::Vec;

const HEADER: usize = 56;
/// A tree of more than this many bytes of blocks is left alone (about 100000 records).
const MAX_BYTES: usize = 512 * 4096;
pub const NULL: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq)]
pub enum Tree {
    ByBlock,
    BySize,
    Inodes,
    FreeInodes,
    Rmap,
    Refcount,
}

impl Tree {
    fn magic(self) -> u32 {
        match self {
            Tree::ByBlock => u32::from_be_bytes(*b"AB3B"),
            Tree::BySize => u32::from_be_bytes(*b"AB3C"),
            Tree::Inodes => u32::from_be_bytes(*b"IAB3"),
            Tree::FreeInodes => u32::from_be_bytes(*b"FIB3"),
            Tree::Rmap => u32::from_be_bytes(*b"RMB3"),
            Tree::Refcount => u32::from_be_bytes(*b"R3FC"),
        }
    }

    pub fn record(self) -> usize {
        match self {
            Tree::ByBlock | Tree::BySize => 8,
            Tree::Inodes | Tree::FreeInodes => 16,
            Tree::Rmap => 24,
            Tree::Refcount => 12,
        }
    }

    /// Bytes of one key slot in an interior block (the reverse map keeps a lowest and a highest key).
    fn key(self) -> usize {
        match self {
            Tree::ByBlock | Tree::BySize => 8,
            Tree::Inodes | Tree::FreeInodes | Tree::Refcount => 4,
            Tree::Rmap => 40,
        }
    }

    fn leaf_max(self, block: usize) -> usize {
        (block - HEADER) / self.record()
    }

    fn node_max(self, block: usize) -> usize {
        (block - HEADER) / (self.key() + 4)
    }

    /// How many blocks each level needs for `records`, the leaves first.
    pub fn shape(self, block: usize, records: usize) -> Vec<usize> {
        let mut shape = alloc::vec![records.div_ceil(self.leaf_max(block)).max(1)];
        while let Some(&below) = shape.last()
            && below > 1
        {
            shape.push(below.div_ceil(self.node_max(block)));
        }
        shape
    }

    pub fn blocks(self, block: usize, records: usize) -> usize {
        self.shape(block, records).iter().sum()
    }
}

/// A tree as read: its records back to back, and the blocks it takes.
pub struct Loaded {
    pub records: Vec<u8>,
    pub blocks: Vec<u32>,
}

fn walk(txn: &Txn, ag: u64, tree: Tree, block: u32, level: u32, out: &mut Loaded) -> Result<()> {
    let size = txn.fs.block_size as usize;
    let position = txn.position(ag, block)?;
    let data = txn.read(position, size)?;
    if be32(&data, 0)? != tree.magic() || be16(&data, 4)? as u32 != level || be32(&data, 48)? as u64 != ag {
        return Err("damaged XFS: bad B+tree block");
    }
    verify(&data, 52)?;
    if data[32..48] != txn.geo.uuid || crate::xfs::be64(&data, 16)? != position / 512 {
        return Err("damaged XFS: a B+tree block of another place");
    }
    if out.blocks.len() >= MAX_BYTES / size || out.blocks.contains(&block) {
        return Err("XFS: a B+tree of this volume is too large or loops");
    }
    out.blocks.push(block);
    let count = be16(&data, 6)? as usize;
    if level == 0 {
        if count > tree.leaf_max(size) {
            return Err(BAD);
        }
        out.records.extend_from_slice(&data[HEADER..HEADER + count * tree.record()]);
        return Ok(());
    }
    let max = tree.node_max(size);
    if count == 0 || count > max {
        return Err(BAD);
    }
    for i in 0..count {
        walk(txn, ag, tree, be32(&data, HEADER + max * tree.key() + i * 4)?, level - 1, out)?;
    }
    Ok(())
}

/// Reads the tree with `levels` levels below `root`.
pub fn load(txn: &Txn, ag: u64, tree: Tree, root: u32, levels: u32) -> Result<Loaded> {
    if !(1..=5).contains(&levels) {
        return Err(BAD);
    }
    let mut out = Loaded { records: Vec::new(), blocks: Vec::new() };
    walk(txn, ag, tree, root, levels - 1, &mut out)?;
    Ok(out)
}

/// The lowest and (for the reverse map) highest key of one record.
fn keys(tree: Tree, record: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    Ok(match tree {
        Tree::ByBlock | Tree::BySize => (record[..8].to_vec(), Vec::new()),
        Tree::Inodes | Tree::FreeInodes | Tree::Refcount => (record[..4].to_vec(), Vec::new()),
        Tree::Rmap => {
            let owner = crate::xfs::be64(record, 8)?;
            let offset = crate::xfs::be64(record, 16)? & !(1 << 61);
            let count = be32(record, 4)?;
            let mut low = record[..4].to_vec();
            low.extend_from_slice(&record[8..16]);
            low.extend_from_slice(&offset.to_be_bytes());
            let last = be32(record, 0)?.checked_add(count.checked_sub(1).ok_or(BAD)?).ok_or(BAD)?;
            // only the file blocks of a file's data and attributes count up
            let counts = super::ag::is_inode(owner) && offset & (1 << 62) == 0;
            let mut high = last.to_be_bytes().to_vec();
            high.extend_from_slice(&record[8..16]);
            high.extend_from_slice(&(offset + if counts { count as u64 - 1 } else { 0 }).to_be_bytes());
            (low, high)
        }
    })
}

/// A key of the reverse map as numbers, for finding the highest.
fn order(key: &[u8]) -> (u32, u64, u64) {
    let be = |from: usize| u64::from_be_bytes(key[from..from + 8].try_into().unwrap());
    (u32::from_be_bytes(key[..4].try_into().unwrap()), be(4), be(12))
}

/// Writes the tree of `records` into `blocks` (as many as `Tree::shape` says); returns the root and the levels.
pub fn build(txn: &mut Txn, ag: u64, tree: Tree, records: &[u8], blocks: &[u32]) -> Result<(u32, u32)> {
    let size = txn.fs.block_size as usize;
    let count = records.len() / tree.record();
    let shape = tree.shape(size, count);
    // never a tree that the next change would not read
    if blocks.len() > MAX_BYTES / size {
        return Err("XFS: a B+tree of this volume would grow too large");
    }
    if blocks.len() != shape.iter().sum::<usize>() {
        return Err("XFS: B+tree size mismatch");
    }
    let mut used = 0;
    // the entries of the level being written: (bytes of the records, keys of each)
    let mut below: Vec<(Vec<u8>, Vec<u8>, u32)> = Vec::new();
    for (level, &width) in shape.iter().enumerate() {
        let mine = &blocks[used..used + width];
        used += width;
        let entries = if level == 0 { count } else { below.len() };
        let mut above = Vec::with_capacity(width);
        let mut next = 0;
        for (i, &block) in mine.iter().enumerate() {
            let take = entries / width + usize::from(i < entries % width);
            let position = txn.position(ag, block)?;
            let old = txn.read(position, size)?;
            let mut data = alloc::vec![0u8; size];
            put32(&mut data, 0, tree.magic());
            put16(&mut data, 4, level as u16);
            put16(&mut data, 6, take as u16);
            put32(&mut data, 8, if i == 0 { NULL } else { mine[i - 1] });
            put32(&mut data, 12, if i + 1 == width { NULL } else { mine[i + 1] });
            put64(&mut data, 16, position / 512);
            if be32(&old, 0)? == tree.magic() {
                data[24..32].copy_from_slice(&old[24..32]); // the log position of the last change
            }
            data[32..48].copy_from_slice(&txn.geo.uuid);
            put32(&mut data, 48, ag as u32);
            let (mut low, mut high) = (Vec::new(), Vec::new());
            if level == 0 {
                let length = tree.record();
                let mine = &records[next * length..(next + take) * length];
                data[HEADER..HEADER + mine.len()].copy_from_slice(mine);
                for (j, record) in mine.chunks(length).enumerate() {
                    let (first, last) = keys(tree, record)?;
                    if j == 0 {
                        low = first;
                    }
                    if !last.is_empty() && (high.is_empty() || order(&last) > order(&high)) {
                        high = last;
                    }
                }
            } else {
                let (key, max) = (tree.key(), tree.node_max(size));
                for (j, (first, last, child)) in below[next..next + take].iter().enumerate() {
                    let at = HEADER + j * key;
                    data[at..at + first.len()].copy_from_slice(first);
                    data[at + first.len()..at + first.len() + last.len()].copy_from_slice(last);
                    put32(&mut data, HEADER + max * key + j * 4, *child);
                    if j == 0 {
                        low = first.clone();
                    }
                    if !last.is_empty() && (high.is_empty() || order(last) > order(&high)) {
                        high = last.clone();
                    }
                }
            }
            next += take;
            stamp(&mut data, 52);
            txn.stage(position, data);
            above.push((low, high, block));
        }
        below = above;
    }
    Ok((blocks[blocks.len() - 1], shape.len() as u32))
}
