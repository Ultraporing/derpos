//! The data of files: changing a range, cutting off and extending, always into new blocks (copy on write), so that the
//! old content stays until the transaction is in the log.

use super::ag::{ATTR_FORK, BMBT_BLOCK, UNWRITTEN};
use super::inode::{BTREE, Dinode, EXTENTS};
use super::{Txn, verify};
use crate::block::Result;
use crate::xfs::{BAD, Extent, be16, be64};
use alloc::vec::Vec;

/// The biggest file DerpOS makes (sparse beyond what is written).
const MAX_SIZE: u64 = 1 << 40;

/// Adds a piece to an extent list sorted by file block, joining neighbours.
fn insert(list: &mut Vec<Extent>, new: Extent) {
    let at = list.partition_point(|e| e.start < new.start);
    list.insert(at, new);
    // adjacent block numbers are always in one group: block 0 of a group holds its header
    let joins = |a: &Extent, b: &Extent| {
        a.unwritten == b.unwritten
            && a.start + a.count == b.start
            && a.block + a.count == b.block
            && a.count + b.count <= 0x1F_FFFF
    };
    for i in [at, at.saturating_sub(1)] {
        if i + 1 < list.len() && joins(&list[i], &list[i + 1]) {
            list[i].count += list[i + 1].count;
            list.remove(i + 1);
        }
    }
}

/// Takes the file blocks `from..to` out of the list; returns what was there.
fn cut(list: &mut Vec<Extent>, from: u64, to: u64) -> Vec<Extent> {
    let mut removed = Vec::new();
    let mut kept = Vec::with_capacity(list.len() + 1);
    for e in list.drain(..) {
        let end = e.start + e.count;
        if end <= from || e.start >= to {
            kept.push(e);
            continue;
        }
        let part = |s: u64, t: u64| Extent { start: s, block: e.block + (s - e.start), count: t - s, ..e };
        if e.start < from {
            kept.push(part(e.start, from));
        }
        removed.push(part(e.start.max(from), end.min(to)));
        if end > to {
            kept.push(part(to, end));
        }
    }
    *list = kept;
    removed
}

impl Txn<'_> {
    /// The extents of a data fork, and the blocks of its extent tree (given back when it is rewritten as a list).
    pub fn data_extents(&self, inode: &Dinode) -> Result<(Vec<Extent>, Vec<u64>)> {
        if !matches!(inode.format(), EXTENTS | BTREE) {
            return Err("XFS: this kind of file cannot be changed");
        }
        // through the change so far: the tree may just have been rebuilt (parent.rs)
        let read = |fsblock| self.read(self.fs.block_offset(fsblock)?, self.fs.block_size as usize);
        let mut tree = Vec::new();
        if inode.format() == BTREE {
            self.fs.tree_blocks(&inode.view(), &read, &mut tree)?;
        }
        let list = self.fs.extent_list_from(&inode.view(), &read)?;
        if inode.format() == BTREE {
            self.check_tree(inode, &tree, list.len() as u64)?;
        }
        if list.windows(2).any(|w| w[0].start + w[0].count > w[1].start) {
            return Err("damaged XFS: overlapping extents");
        }
        Ok((list, tree))
    }

    /// Every block of an extent tree belongs to this file and this place and is intact, and its leaves hold as many
    /// extents as the inode counts.
    fn check_tree(&self, inode: &Dinode, blocks: &[u64], extents: u64) -> Result<()> {
        let mut in_leaves = 0;
        for &fsblock in blocks {
            let position = self.fs.block_offset(fsblock)?;
            let data = self.read(position, self.fs.block_size as usize)?;
            verify(&data, 64)?;
            if data[40..56] != self.geo.uuid || be64(&data, 24)? != position / 512 || be64(&data, 56)? != inode.number {
                return Err("damaged XFS: an extent tree block of another file or place");
            }
            if be16(&data, 4)? == 0 {
                in_leaves += be16(&data, 6)? as u64;
            }
        }
        if in_leaves != extents || extents != inode.extent_count() {
            return Err("damaged XFS: the extent tree and the inode do not agree");
        }
        Ok(())
    }

    /// Frees everything the attribute fork holds outside the inode.
    pub fn free_attributes(&mut self, inode: &Dinode) -> Result<()> {
        if inode.raw[82] == 0 || inode.attr_format() == super::inode::LOCAL {
            return Ok(());
        }
        let count = inode.attr_extent_count() as usize;
        let fork = inode.attr_fork();
        if inode.attr_format() != EXTENTS || count * 16 > fork.len() {
            return Err("XFS: the file has large extended attributes; DerpOS cannot remove it");
        }
        let view = crate::xfs::Inode {
            number: inode.number,
            mode: inode.mode(),
            size: 0,
            format: EXTENTS,
            extents: count as u64,
            fork: inode.raw[fork].to_vec(),
        };
        let list = self.fs.extent_list(&view)?;
        self.free_extents(inode.number, &list, ATTR_FORK)
    }

    /// Frees the blocks of extents of one fork; the reverse map knows the unwritten ones as such.
    pub fn free_extents(&mut self, owner: u64, extents: &[Extent], fork: u64) -> Result<()> {
        for e in extents {
            let state = if e.unwritten { UNWRITTEN } else { 0 };
            self.free(e.block, e.count as u32, owner, e.start | fork | state)?;
        }
        Ok(())
    }

    pub fn free_tree_blocks(&mut self, owner: u64, blocks: &[u64]) -> Result<()> {
        for &block in blocks {
            self.free(block, 1, owner, BMBT_BLOCK)?;
        }
        Ok(())
    }

    /// The current content of the file blocks `from..to`, zeros where nothing is written and from byte `end` on.
    fn old_blocks(&self, list: &[Extent], from: u64, to: u64, end: u64) -> Result<Vec<u8>> {
        let size = self.fs.block_size;
        let mut out = crate::mem::file_buffer(((to - from) * size) as usize)?;
        for e in list {
            let (s, t) = (e.start.max(from), (e.start + e.count).min(to));
            if e.unwritten || s >= t || s * size >= end {
                continue;
            }
            let length = ((t * size).min(end) - s * size) as usize;
            let at = ((s - from) * size) as usize;
            self.fs.read_raw(self.fs.block_offset(e.block + (s - e.start))?, &mut out[at..at + length])?;
        }
        Ok(out)
    }

    /// Puts new blocks with `content` at file block `from` of the list.
    fn place(&mut self, inode: &Dinode, list: &mut Vec<Extent>, from: u64, content: &[u8]) -> Result<()> {
        let size = self.fs.block_size;
        let mut at = from;
        let end = from + content.len() as u64 / size;
        // next to what is before it, else in the group of the inode
        let mut near = list
            .iter()
            .rfind(|e| e.start < from)
            .map(|e| e.block + e.count)
            .unwrap_or((inode.number >> self.fs.inop_blk_log) >> self.fs.ag_blk_log << self.fs.ag_blk_log);
        while at < end {
            let (block, count) = self.alloc(near, (end - at).min(0x1F_FFFF) as u32, inode.number, at)?;
            let first = ((at - from) * size) as usize;
            let data = crate::mem::copy(&content[first..first + (count as u64 * size) as usize])?;
            self.write_new(self.fs.block_offset(block)?, data);
            insert(list, Extent { start: at, block, count: count as u64, unwritten: false });
            at += count as u64;
            near = block + count as u64;
        }
        Ok(())
    }

    /// Writes `data` at `offset` and sets the size to `new_size`. With `replace`, nothing of the old content stays.
    pub fn change_data(
        &mut self,
        inode: &mut Dinode,
        offset: u64,
        data: &[u8],
        new_size: u64,
        replace: bool,
    ) -> Result<()> {
        let size = self.fs.block_size;
        let data_end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
        if new_size > MAX_SIZE || data_end > new_size {
            return Err("file too large");
        }
        let (mut list, tree) = self.data_extents(inode)?;
        let old_blocks: u64 = list.iter().map(|e| e.count).sum::<u64>() + tree.len() as u64;
        let attributes = inode.blocks().checked_sub(old_blocks).ok_or("damaged XFS: the block count is wrong")?;
        let old_size = if replace { 0 } else { inode.size() };
        let valid = old_size.min(new_size);
        // everything past the end goes, also space Linux allocated ahead
        let mut removed = cut(&mut list, valid.div_ceil(size), u64::MAX);
        if replace {
            removed.append(&mut cut(&mut list, 0, u64::MAX));
        }
        let mut ranges = Vec::new();
        if !data.is_empty() {
            ranges.push((offset / size, data_end.div_ceil(size)));
        }
        // the block that holds the old end is zeroed behind it before the file grows or shrinks around it
        let tail = valid / size;
        if new_size != old_size
            && valid % size != 0
            && !ranges.iter().any(|&(a, b)| a <= tail && tail < b)
            && list.iter().any(|e| !e.unwritten && e.start <= tail && tail < e.start + e.count)
        {
            ranges.push((tail, tail + 1));
        }
        for (from, to) in ranges {
            if to - from > 1 << 20 {
                return Err("file too large");
            }
            let mut content = self.old_blocks(&list, from, to, valid)?;
            let (start, end) = (from * size, to * size);
            if offset < end && data_end > start {
                let (s, t) = (offset.max(start), data_end.min(end));
                content[(s - start) as usize..(t - start) as usize]
                    .copy_from_slice(data.get((s - offset) as usize..(t - offset) as usize).ok_or(BAD)?);
            }
            removed.append(&mut cut(&mut list, from, to));
            self.place(inode, &mut list, from, &content)?;
        }
        self.free_extents(inode.number, &removed, 0)?;
        let tree = self.store_extents(inode, &list, &tree)?;
        inode.set_fork_blocks(&list, tree, attributes)?;
        inode.set_size(new_size);
        inode.drop_privileges();
        inode.touch(true);
        Ok(())
    }
}
