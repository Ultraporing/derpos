//! Reading a directory strictly (every block verified), and storing its new entries in the blocks it has, plus new ones
//! or minus those it no longer needs.

use super::ag::Rmap;
use super::dirbuild::{self, Entry, Image, Layout};
use super::inode::{Dinode, LOCAL};
use super::{Txn, put64, stamp, verify};
use crate::block::Result;
use crate::xfs::{DATA_BLOCKS, Extent, be16, be32, be64};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

const BAD_DIR: &str = "damaged XFS directory";

/// Filesystem blocks such a folder maps at most: its data, and as much again for the leaf and free index blocks.
fn max_mapped(per_block: u64) -> u64 {
    2 * DATA_BLOCKS.load(Ordering::Relaxed) * per_block
}

/// The biggest folder DerpOS changes: all its entries and blocks are built in memory, so it goes with the memory.
fn max_entries() -> usize {
    (crate::mem::file_limit() / 4096).clamp(50_000, 1 << 20) as usize
}

pub struct Directory {
    pub parent: u64,
    pub entries: Vec<Entry>,
}

impl Directory {
    pub fn find(&self, name: &[u8]) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name)
    }
}

fn short(data: &[u8]) -> Result<Directory> {
    let (count, big) = (*data.first().ok_or(BAD_DIR)? as usize, *data.get(1).ok_or(BAD_DIR)?);
    let width = if big > 0 { 8 } else { 4 };
    let number = |at: usize| if width == 8 { be64(data, at) } else { be32(data, at).map(u64::from) };
    let mut out = Directory { parent: number(2)?, entries: Vec::new() };
    let mut at = 2 + width;
    for _ in 0..count {
        let length = *data.get(at).ok_or(BAD_DIR)? as usize;
        let name = crate::mem::copy(data.get(at + 3..at + 3 + length).ok_or(BAD_DIR)?)?;
        let ftype = *data.get(at + 3 + length).ok_or(BAD_DIR)?;
        crate::fs::push_entry(&mut out.entries, Entry { name, ftype, inode: number(at + 4 + length)? })?;
        at += 4 + length + width;
    }
    Ok(out)
}

/// The names of one data block; "." is skipped, ".." gives the parent.
fn data_names(block: &[u8], end: usize, out: &mut Directory) -> Result<()> {
    let mut at = 64;
    while at + 8 <= end {
        if be16(block, at)? == 0xFFFF {
            let length = be16(block, at + 2)? as usize;
            if length < 8 || length % 8 != 0 {
                return Err(BAD_DIR);
            }
            at += length;
            continue;
        }
        let number = be64(block, at)?;
        let length = *block.get(at + 8).ok_or(BAD_DIR)? as usize;
        let name = block.get(at + 9..at + 9 + length).ok_or(BAD_DIR)?;
        let ftype = *block.get(at + 9 + length).ok_or(BAD_DIR)?;
        if name == b".." {
            out.parent = number;
        } else if name != b"." {
            if length == 0 || out.entries.len() >= max_entries() {
                return Err("XFS: the folder has too many entries for DerpOS");
            }
            let name = crate::mem::copy(name)?;
            crate::fs::push_entry(&mut out.entries, Entry { name, inode: number, ftype })?;
        }
        at += (8 + 1 + length + 1 + 2).next_multiple_of(8);
    }
    Ok(())
}

impl Txn<'_> {
    pub fn read_directory(&self, inode: &Dinode) -> Result<Directory> {
        if !inode.is_dir() {
            return Err("not a directory");
        }
        if inode.format() == LOCAL {
            let fork = &inode.raw[inode.data_fork()];
            return short(fork.get(..inode.size() as usize).ok_or(BAD_DIR)?);
        }
        let per_block = 1u64 << self.fs.dir_blk_log;
        let unit = self.fs.block_size * per_block;
        let (list, _) = self.data_extents(inode)?;
        let mut out = Directory { parent: 0, entries: Vec::new() };
        let blocks = inode.size() / unit;
        if blocks > DATA_BLOCKS.load(Ordering::Relaxed) {
            return Err("XFS directory too big");
        }
        for index in 0..blocks {
            let offsets = index * per_block..(index + 1) * per_block;
            let parts: Vec<u64> = offsets.filter_map(|at| mapped_block(&list, at)).collect();
            if parts.is_empty() {
                continue;
            }
            if parts.len() as u64 != per_block {
                return Err(BAD_DIR);
            }
            let (position, block) = self.directory_block(&parts)?;
            let end = match &block[..4] {
                b"XDD3" => block.len(),
                b"XDB3" => {
                    let entries = be32(&block, block.len() - 8)? as usize;
                    entries.checked_mul(8).and_then(|n| (block.len() - 8).checked_sub(n)).ok_or(BAD_DIR)?
                }
                _ => return Err(BAD_DIR),
            };
            verify(&block, 4)?;
            if be64(&block, 40)? != inode.number || be64(&block, 8)? != position / 512 {
                return Err(BAD_DIR);
            }
            data_names(&block, end, &mut out)?;
        }
        if out.parent == 0 {
            return Err(BAD_DIR);
        }
        Ok(out)
    }

    /// One directory block from its filesystem blocks (wherever Linux put them): the position of the first and the
    /// content.
    fn directory_block(&self, parts: &[u64]) -> Result<(u64, Vec<u8>)> {
        let size = self.fs.block_size as usize;
        let position = self.fs.block_offset(*parts.first().ok_or(BAD_DIR)?)?;
        // a block in one piece is staged and read as a whole
        if parts.windows(2).all(|w| w[0] + 1 == w[1]) {
            return Ok((position, self.read(position, size * parts.len())?));
        }
        let mut data = Vec::with_capacity(size * parts.len());
        for &part in parts {
            data.extend_from_slice(&self.read(self.fs.block_offset(part)?, size)?);
        }
        Ok((position, data))
    }

    /// Every mapped directory block (leaves and free index too) is a sound block of this directory at this place:
    /// only such blocks are written over.
    fn check_blocks(&self, owner: u64, mapped: &BTreeMap<u64, u64>) -> Result<()> {
        let per_block = 1u64 << self.fs.dir_blk_log;
        let leaves = dirbuild::LEAF_OFFSET / self.fs.block_size;
        let free = dirbuild::FREE_OFFSET / self.fs.block_size;
        let mut checked = 0;
        for &start in mapped.keys().filter(|&&at| at % per_block == 0) {
            let parts: Vec<u64> = (start..start + per_block).filter_map(|at| mapped.get(&at).copied()).collect();
            if parts.len() as u64 != per_block {
                return Err(BAD_DIR);
            }
            checked += per_block;
            let (position, block) = self.directory_block(&parts)?;
            // where the checksum, the address and the owner lie
            let (crc, address, at) = if start >= leaves && start < free {
                if !matches!(be16(&block, 8)?, 0x3DF1 | 0x3DFF | 0x3EBE) {
                    return Err(BAD_DIR);
                }
                (12, 16, 48)
            } else {
                let magic: &[&[u8]] = if start < leaves { &[b"XDB3", b"XDD3"] } else { &[b"XDF3"] };
                if !magic.contains(&&block[..4]) {
                    return Err(BAD_DIR);
                }
                (4, 8, 40)
            };
            let uuid = if crc == 12 { 32 } else { 24 };
            verify(&block, crc)?;
            if be64(&block, at)? != owner || be64(&block, address)? != position / 512 {
                return Err(BAD_DIR);
            }
            if block[uuid..uuid + 16] != self.geo.uuid {
                return Err(BAD_DIR);
            }
        }
        // no block that does not start a whole directory block
        if checked != mapped.len() as u64 {
            return Err(BAD_DIR);
        }
        Ok(())
    }

    /// Writes the entries of `directory` as the content of `inode`.
    pub fn store_directory(&mut self, inode: &mut Dinode, directory: &Directory) -> Result<()> {
        if directory.entries.len() > max_entries() {
            return Err("XFS: the folder has too many entries for DerpOS");
        }
        let (old, tree) = match inode.format() {
            LOCAL => (Vec::new(), Vec::new()),
            _ => self.data_extents(inode)?,
        };
        let layout = Layout {
            block: (self.fs.block_size << self.fs.dir_blk_log) as usize,
            fsblock: self.fs.block_size as usize,
            fork: inode.data_fork().len(),
            uuid: &self.geo.uuid,
            inode: inode.number,
            parent: directory.parent,
        };
        let image = dirbuild::build(&layout, &directory.entries)?;
        let per_block = 1u64 << self.fs.dir_blk_log;
        if let Image::Blocks { blocks, size } = &image
            && (size / layout.block as u64 > DATA_BLOCKS.load(Ordering::Relaxed)
                || blocks.len() as u64 * per_block > max_mapped(per_block))
        {
            return Err("XFS: the folder has too many entries for DerpOS");
        }
        // file block to filesystem block
        let mut mapped = BTreeMap::new();
        for e in &old {
            if e.count > max_mapped(per_block).saturating_sub(mapped.len() as u64) {
                return Err("XFS directory too big");
            }
            (0..e.count).for_each(|i| {
                mapped.insert(e.start + i, e.block + i);
            });
        }
        self.check_blocks(inode.number, &mapped)?;
        let had = mapped.len() as u64 + tree.len() as u64;
        let attributes = inode.blocks().checked_sub(had).ok_or("damaged XFS: the block count is wrong")?;
        match image {
            Image::Short(data) => {
                inode.set_local(&data)?;
                inode.set_size(data.len() as u64);
                inode.set_blocks(attributes);
                self.free_tree_blocks(inode.number, &tree)?;
            }
            Image::Blocks { blocks, size } => {
                let list = self.place_directory(inode.number, blocks, &mut mapped)?;
                let tree = self.store_extents(inode, &list, &tree)?;
                inode.set_fork_blocks(&list, tree, attributes)?;
                inode.set_size(size);
            }
        }
        for (&offset, &block) in &mapped {
            self.free(block, 1, inode.number, offset)?;
        }
        inode.touch(true);
        Ok(())
    }

    /// Stages the directory blocks. One that was there stays in its blocks, in one piece or not, so removing names
    /// needs no space. A new one gets a run of blocks, or else blocks the folder no longer needs: a full volume has
    /// no others to give. What stays in `mapped` is freed.
    fn place_directory(
        &mut self,
        owner: u64,
        blocks: Vec<dirbuild::DirBlock>,
        mapped: &mut BTreeMap<u64, u64>,
    ) -> Result<Vec<Extent>> {
        let per_block = 1u64 << self.fs.dir_blk_log;
        // first what stays, so that nothing of it is taken for a new block
        let kept: Vec<Vec<u64>> = blocks
            .iter()
            .map(|b| (b.offset..b.offset + per_block).filter_map(|at| mapped.remove(&at)).collect())
            .collect();
        let mut list: Vec<Extent> = Vec::new();
        let mut near = (owner >> self.fs.inop_blk_log) >> self.fs.ag_blk_log << self.fs.ag_blk_log;
        for (block, mut parts) in blocks.into_iter().zip(kept) {
            if parts.is_empty() {
                parts = self.new_directory_block(near, owner, block.offset, mapped)?;
            }
            near = parts.last().ok_or(BAD_DIR)? + 1;
            for (i, &fsblock) in parts.iter().enumerate() {
                let extent = Extent { start: block.offset + i as u64, block: fsblock, count: 1, unwritten: false };
                match list.last_mut() {
                    Some(e) if e.start + e.count == extent.start && e.block + e.count == fsblock => e.count += 1,
                    _ => list.push(extent),
                }
            }
            self.stage_directory_block(&parts, block)?;
        }
        list.sort_by_key(|e| e.start);
        Ok(list)
    }

    /// The blocks for a directory block at file block `offset`.
    fn new_directory_block(
        &mut self,
        near: u64,
        owner: u64,
        offset: u64,
        spare: &mut BTreeMap<u64, u64>,
    ) -> Result<Vec<u64>> {
        let per_block = 1u64 << self.fs.dir_blk_log;
        let full = match self.alloc_run(near, per_block as u32, owner, offset) {
            Ok(first) => return Ok((first..first + per_block).collect()),
            Err(e) => e,
        };
        if (spare.len() as u64) < per_block {
            return Err(full);
        }
        let mut parts = Vec::new();
        for at in offset..offset + per_block {
            let (was, fsblock) = spare.pop_first().ok_or(BAD_DIR)?;
            // the block moves within the folder: only the reverse map has to know
            let (no, block) = (fsblock >> self.fs.ag_blk_log, fsblock & ((1 << self.fs.ag_blk_log) - 1));
            let ag = self.ag(no)?;
            ag.unmap(block as u32, 1, owner, was)?;
            ag.map(Rmap { start: block as u32, count: 1, owner, offset: at })?;
            parts.push(fsblock);
        }
        Ok(parts)
    }

    fn stage_directory_block(&mut self, parts: &[u64], mut block: dirbuild::DirBlock) -> Result<()> {
        let (position, old) = self.directory_block(parts)?;
        put64(&mut block.data, block.address_at, position / 512);
        // keep the log position of a block that was one of this kind
        let lsn = block.address_at + 8;
        if old[block.address_at..lsn] == block.data[block.address_at..lsn] {
            block.data[lsn..lsn + 8].copy_from_slice(&old[lsn..lsn + 8]);
        }
        stamp(&mut block.data, block.crc_at);
        if parts.windows(2).all(|w| w[0] + 1 == w[1]) {
            self.stage(position, block.data);
            return Ok(());
        }
        for (&part, data) in parts.iter().zip(block.data.chunks(self.fs.block_size as usize)) {
            self.stage_piece(self.fs.block_offset(part)?, crate::mem::copy(data)?);
        }
        Ok(())
    }
}

/// The filesystem block of file block `offset` in a sorted extent list.
fn mapped_block(list: &[Extent], offset: u64) -> Option<u64> {
    let e = list[..list.partition_point(|e| e.start <= offset)].last()?;
    (offset < e.start + e.count).then(|| e.block + (offset - e.start))
}
