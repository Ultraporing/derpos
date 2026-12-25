//! One allocation group being changed: its free space, reverse map and free list, and giving out and taking back
//! blocks. The trees are checked against each other before anything is changed: the volume is not trusted.

use super::btree::{self, Tree};
use super::{Txn, verify};
use crate::block::Result;
use crate::xfs::{BAD, be32, be64};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const OWN_AG: u64 = -5i64 as u64;
pub const OWN_INOBT: u64 = -6i64 as u64;
pub const OWN_INODES: u64 = -7i64 as u64;
pub const ATTR_FORK: u64 = 1 << 63;
pub const BMBT_BLOCK: u64 = 1 << 62;
pub const UNWRITTEN: u64 = 1 << 61;
const FLAGS: u64 = 7 << 61;
pub const AGFL_HEADER: usize = 36;

pub fn is_inode(owner: u64) -> bool {
    owner < 1 << 56
}

#[derive(Clone, Copy)]
pub struct Rmap {
    pub start: u32,
    pub count: u32,
    pub owner: u64,
    /// File block and fork flags.
    pub offset: u64,
}

impl Rmap {
    /// The offset `by` blocks further into this record.
    fn offset_at(&self, by: u32) -> u64 {
        if is_inode(self.owner) && self.offset & BMBT_BLOCK == 0 { self.offset + by as u64 } else { self.offset }
    }

    fn continues(&self, next: &Rmap) -> bool {
        self.owner == next.owner
            && self.offset & FLAGS == next.offset & FLAGS
            && self.start + self.count == next.start
            && self.offset_at(self.count) == next.offset
    }

    fn key(&self) -> (u32, u64, u64) {
        (self.start, self.owner, self.offset)
    }
}

pub struct Ag {
    pub no: u64,
    /// The first sector of the group header as it was (the fields that change are set at the end).
    pub agf: Vec<u8>,
    pub length: u32,
    /// Free extents by start block.
    pub free: BTreeMap<u32, u32>,
    pub free_blocks: u64,
    pub rmap: Option<Vec<Rmap>>,
    /// The blocks of the trees by block, by size and of the reverse map.
    pub tree_blocks: [Vec<u32>; 3],
    pub agfl: Vec<u32>,
    /// Blocks below this one hold the group headers.
    first: u32,
    pub changed: bool,
    pub inodes: Option<super::ialloc::Inodes>,
    pub refcounts: Option<super::refcount::Refcounts>,
}

impl Ag {
    /// Free blocks, free list and the blocks of the free space trees: what the superblock counts as free.
    pub fn counted_free(free: u64, listed: u64, trees: u64) -> u64 {
        free + listed + trees
    }

    pub fn load(txn: &Txn, no: u64) -> Result<Ag> {
        let sector = txn.geo.sector;
        let base = txn.position(no, 0)?;
        let agf = txn.read(base + sector as u64, sector)?;
        if &agf[0..4] != b"XAGF" || be32(&agf, 8)? as u64 != no || agf[64..80] != txn.geo.uuid {
            return Err("damaged XFS: bad allocation group header");
        }
        verify(&agf, 216)?;
        let length = be32(&agf, 12)?;
        let first = (4 * sector as u64).div_ceil(txn.fs.block_size) as u32;
        if length as u64 > txn.fs.ag_blocks || length <= first {
            return Err(BAD);
        }
        let by_block = btree::load(txn, no, Tree::ByBlock, be32(&agf, 16)?, be32(&agf, 28)?)?;
        let by_size = btree::load(txn, no, Tree::BySize, be32(&agf, 20)?, be32(&agf, 32)?)?;
        let mut free = BTreeMap::new();
        let (mut total, mut end) = (0u64, first as u64);
        for record in by_block.records.chunks(8) {
            let (start, count) = (be32(record, 0)?, be32(record, 4)?);
            if (start as u64) < end || count == 0 || start as u64 + count as u64 > length as u64 {
                return Err("damaged XFS: bad free space record");
            }
            end = start as u64 + count as u64;
            total += count as u64;
            free.insert(start, count);
        }
        if total != be32(&agf, 52)? as u64 || by_size.records.len() != by_block.records.len() {
            return Err("damaged XFS: the free space does not add up");
        }
        let mut ag = Ag {
            no,
            length,
            free,
            free_blocks: total,
            rmap: None,
            tree_blocks: [by_block.blocks, by_size.blocks, Vec::new()],
            agfl: Vec::new(),
            first,
            changed: false,
            inodes: None,
            refcounts: None,
            agf,
        };
        if txn.geo.rmapbt {
            ag.load_rmap(txn)?;
        }
        ag.load_free_list(txn)?;
        ag.check_blocks(txn)?;
        ag.check_log(txn)?;
        Ok(ag)
    }

    fn load_rmap(&mut self, txn: &Txn) -> Result<()> {
        let tree = btree::load(txn, self.no, Tree::Rmap, be32(&self.agf, 24)?, be32(&self.agf, 36)?)?;
        let mut list = Vec::new();
        for record in tree.records.chunks(24) {
            let r = Rmap {
                start: be32(record, 0)?,
                count: be32(record, 4)?,
                owner: be64(record, 8)?,
                offset: be64(record, 16)?,
            };
            if r.count == 0 || r.start as u64 + r.count as u64 > self.length as u64 {
                return Err("damaged XFS: bad reverse map record");
            }
            // a block that something owns is not free
            if let Some((&start, &count)) = self.free.range(..r.start + r.count).next_back()
                && start + count > r.start
            {
                return Err("damaged XFS: a used block is marked free");
            }
            list.push(r);
        }
        if list.windows(2).any(|w| w[0].key() >= w[1].key()) {
            return Err("damaged XFS: the reverse map is out of order");
        }
        self.tree_blocks[2] = tree.blocks;
        self.rmap = Some(list);
        Ok(())
    }

    fn load_free_list(&mut self, txn: &Txn) -> Result<()> {
        let sector = txn.geo.sector;
        let data = txn.read(txn.position(self.no, 0)? + 3 * sector as u64, sector)?;
        if &data[0..4] != b"XAFL" || be32(&data, 4)? as u64 != self.no {
            return Err("damaged XFS: bad free list");
        }
        verify(&data, 32)?;
        let size = (sector - AGFL_HEADER) / 4;
        let (first, count) = (be32(&self.agf, 40)? as usize, be32(&self.agf, 48)? as usize);
        if first >= size || count > size {
            return Err(BAD);
        }
        for i in 0..count {
            let block = be32(&data, AGFL_HEADER + (first + i) % size * 4)?;
            if block < self.first || block >= self.length || self.is_free(block, 1) || self.agfl.contains(&block) {
                return Err("damaged XFS: bad free list entry");
            }
            self.agfl.push(block);
        }
        Ok(())
    }

    /// The trees and the free list share their blocks among each other at the end, so each is there once and in use.
    fn check_blocks(&self, txn: &Txn) -> Result<()> {
        let log = |b: u32| super::guard::in_log(txn, self.no, b, 1);
        let mut all = self.tree_blocks.concat();
        all.extend_from_slice(&self.agfl);
        all.sort_unstable();
        let twice = all.windows(2).any(|w| w[0] == w[1]);
        if twice || all.iter().any(|&b| b < self.first || b >= self.length || self.is_free(b, 1) || log(b)) {
            return Err("damaged XFS: a tree block is used twice or marked free");
        }
        Ok(())
    }

    /// The log is never free.
    fn check_log(&self, txn: &Txn) -> Result<()> {
        let geo = txn.geo;
        let (ag, block) = (geo.log_start >> txn.fs.ag_blk_log, geo.log_start & ((1 << txn.fs.ag_blk_log) - 1));
        if ag == self.no && self.is_free(block as u32, geo.log_blocks) {
            return Err("damaged XFS: the log is marked free");
        }
        Ok(())
    }

    fn is_free(&self, start: u32, count: u32) -> bool {
        self.free.range(..start.saturating_add(count)).next_back().is_some_and(|(&s, &c)| s + c > start)
    }

    /// Takes `count` blocks out of the free extent that starts at or before `at`.
    fn carve(&mut self, at: u32, count: u32) -> Result<()> {
        let (&start, &length) = self.free.range(..=at).next_back().ok_or(BAD)?;
        if at as u64 + count as u64 > start as u64 + length as u64 {
            return Err(BAD);
        }
        self.free.remove(&start);
        if at > start {
            self.free.insert(start, at - start);
        }
        if at + count < start + length {
            self.free.insert(at + count, start + length - at - count);
        }
        self.free_blocks -= count as u64;
        self.changed = true;
        Ok(())
    }

    /// Where to take up to `want` blocks: at `hint` if free, else the smallest extent that holds them all, else the
    /// largest one. With `align`, only the whole amount at an aligned block counts.
    pub fn find(&self, hint: u32, want: u32, align: u32) -> Option<(u32, u32)> {
        if align > 1 {
            return self.free.iter().find_map(|(&start, &count)| {
                let at = start.checked_next_multiple_of(align)?;
                (at as u64 + want as u64 <= start as u64 + count as u64).then_some((at, want))
            });
        }
        if let Some((&start, &count)) = self.free.range(..=hint).next_back()
            && hint < start + count
        {
            return Some((hint, want.min(start + count - hint)));
        }
        let fit = self.free.iter().filter(|e| *e.1 >= want).min_by_key(|e| *e.1);
        fit.or_else(|| self.free.iter().max_by_key(|e| *e.1)).map(|(&start, &count)| (start, want.min(count)))
    }

    pub fn take(&mut self, start: u32, count: u32, owner: u64, offset: u64) -> Result<()> {
        self.carve(start, count)?;
        self.map(Rmap { start, count, owner, offset })
    }

    pub fn map(&mut self, new: Rmap) -> Result<()> {
        let Some(list) = &mut self.rmap else { return Ok(()) };
        let at = list.partition_point(|r| r.key() < new.key());
        list.insert(at, new);
        // other files' records over the same blocks (reflink) may lie between neighbours
        if let Some(after) = list.iter().position(|r| list[at].continues(r)) {
            list[at].count += list[after].count;
            list.remove(after);
        }
        if let Some(before) = list[..at].iter().rposition(|r| r.continues(&list[at])) {
            list[before].count += list[at].count;
            list.remove(at);
        }
        self.changed = true;
        Ok(())
    }

    /// Takes the owner's claim on the blocks out of the reverse map.
    pub fn unmap(&mut self, start: u32, count: u32, owner: u64, offset: u64) -> Result<()> {
        let Some(list) = &mut self.rmap else { return Ok(()) };
        let end = start as u64 + count as u64;
        let at = list
            .iter()
            .position(|r| {
                r.owner == owner
                    && r.start <= start
                    && end <= r.start as u64 + r.count as u64
                    && r.offset & FLAGS == offset & FLAGS
                    && r.offset_at(start - r.start) == offset
            })
            .ok_or("damaged XFS: the reverse map does not know these blocks")?;
        let old = list.remove(at);
        self.changed = true;
        if start > old.start {
            self.map(Rmap { count: start - old.start, ..old })?;
        }
        let rest = old.start + old.count - (start + count);
        if rest > 0 {
            let offset = old.offset_at(start + count - old.start);
            self.map(Rmap { start: start + count, count: rest, owner, offset })?;
        }
        Ok(())
    }

    /// Gives blocks back to the free space.
    pub fn release(&mut self, start: u32, count: u32) -> Result<()> {
        let end = start as u64 + count as u64;
        if start < self.first || count == 0 || end > self.length as u64 || self.is_free(start, count) {
            return Err("damaged XFS: freeing blocks that cannot be freed");
        }
        let (mut from, mut length) = (start, count);
        if let Some((&s, &c)) = self.free.range(..start).next_back()
            && s + c == start
        {
            self.free.remove(&s);
            (from, length) = (s, length + c);
        }
        if let Some(c) = self.free.remove(&(start + count)) {
            length += c;
        }
        self.free.insert(from, length);
        self.free_blocks += count as u64;
        self.changed = true;
        Ok(())
    }
}

impl Txn<'_> {
    pub fn ag(&mut self, no: u64) -> Result<&mut Ag> {
        if !self.ags.contains_key(&no) {
            let ag = Ag::load(self, no)?;
            self.ags.insert(no, ag);
        }
        self.ags.get_mut(&no).ok_or(BAD)
    }

    /// Allocates up to `want` blocks in one piece, near `near` (a filesystem block): (first block, how many). Each
    /// group keeps a reserve for its trees and for Linux.
    pub fn alloc(&mut self, near: u64, want: u32, owner: u64, offset: u64) -> Result<(u64, u32)> {
        let (first, hint) = (near >> self.fs.ag_blk_log, (near & ((1 << self.fs.ag_blk_log) - 1)) as u32);
        let count = self.fs.ag_count;
        for i in 0..count {
            let no = (first + i) % count;
            let bits = self.fs.ag_blk_log;
            let ag = self.ag(no)?;
            let reserve = ag.length as u64 / 32 + 16;
            let spare = ag.free_blocks.saturating_sub(reserve).min(u32::MAX as u64) as u32;
            if spare == 0 {
                continue;
            }
            let hint = if i == 0 { hint } else { 0 };
            if let Some((start, got)) = ag.find(hint, want.min(spare).min(0x1F_FFFF), 1) {
                ag.take(start, got, owner, offset)?;
                return Ok(((no << bits) | start as u64, got));
            }
        }
        Err("XFS: no space left")
    }

    /// Allocates exactly `count` blocks in one piece, near `near`: a directory block of several filesystem blocks is
    /// written as one run.
    pub fn alloc_run(&mut self, near: u64, count: u32, owner: u64, offset: u64) -> Result<u64> {
        let (first, hint) = (near >> self.fs.ag_blk_log, (near & ((1 << self.fs.ag_blk_log) - 1)) as u32);
        let groups = self.fs.ag_count;
        for i in 0..groups {
            let no = (first + i) % groups;
            let bits = self.fs.ag_blk_log;
            let ag = self.ag(no)?;
            if ag.free_blocks < ag.length as u64 / 32 + 16 + count as u64 {
                continue;
            }
            let whole = |found: &(u32, u32)| found.1 == count;
            // block 0 is never free: without the hint the smallest extent that holds them all is taken
            let near = if i == 0 { ag.find(hint, count, 1).filter(whole) } else { None };
            if let Some((start, _)) = near.or_else(|| ag.find(0, count, 1).filter(whole)) {
                ag.take(start, count, owner, offset)?;
                return Ok((no << bits) | start as u64);
            }
        }
        Err("XFS: no space, or the free space is too fragmented for this folder")
    }

    /// Queues blocks to be freed when the transaction is written.
    pub fn free(&mut self, fsblock: u64, count: u32, owner: u64, offset: u64) -> Result<()> {
        let (no, block) = (fsblock >> self.fs.ag_blk_log, fsblock & ((1 << self.fs.ag_blk_log) - 1));
        if count == 0 || block + count as u64 > self.fs.ag_blocks || no >= self.fs.ag_count {
            return Err(BAD);
        }
        self.freed.push(super::Freed { fsblock, count, owner, offset });
        Ok(())
    }
}
