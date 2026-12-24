//! Reading a directory strictly (every block verified), and storing its new entries in the blocks it has, plus new ones
//! or minus those it no longer needs.

use super::dirbuild::{self, Entry, Image, Layout};
use super::inode::{Dinode, LOCAL};
use super::{Txn, put64, stamp, verify};
use crate::block::Result;
use crate::xfs::{Extent, be16, be32, be64};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// The biggest folder DerpOS changes.
const MAX_ENTRIES: usize = 50_000;
const BAD_DIR: &str = "damaged XFS directory";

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
        let name = data.get(at + 3..at + 3 + length).ok_or(BAD_DIR)?.to_vec();
        let ftype = *data.get(at + 3 + length).ok_or(BAD_DIR)?;
        out.entries.push(Entry { name, ftype, inode: number(at + 4 + length)? });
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
            if length == 0 || out.entries.len() >= MAX_ENTRIES {
                return Err("XFS: the folder has too many entries for DerpOS");
            }
            out.entries.push(Entry { name: name.to_vec(), inode: number, ftype });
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
        let size = self.fs.block_size;
        let (list, _) = self.data_extents(inode)?;
        let mut out = Directory { parent: 0, entries: Vec::new() };
        let blocks = inode.size() / size;
        if blocks > 1 << 14 {
            return Err("XFS directory too big");
        }
        for offset in 0..blocks {
            let Some(e) = list.iter().find(|e| e.start <= offset && offset < e.start + e.count) else { continue };
            let position = self.fs.block_offset(e.block + (offset - e.start))?;
            let block = self.read(position, size as usize)?;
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

    /// Writes the entries of `directory` as the content of `inode`.
    pub fn store_directory(&mut self, inode: &mut Dinode, directory: &Directory) -> Result<()> {
        if directory.entries.len() > MAX_ENTRIES {
            return Err("XFS: the folder has too many entries for DerpOS");
        }
        let (old, tree) = match inode.format() {
            LOCAL => (Vec::new(), Vec::new()),
            _ => self.data_extents(inode)?,
        };
        let layout = Layout {
            block: self.fs.block_size as usize,
            fork: inode.data_fork().len(),
            uuid: &self.geo.uuid,
            inode: inode.number,
            parent: directory.parent,
        };
        let image = dirbuild::build(&layout, &directory.entries)?;
        // file block to filesystem block
        let mut mapped = BTreeMap::new();
        for e in &old {
            if mapped.len() as u64 + e.count > 1 << 15 {
                return Err("XFS directory too big");
            }
            (0..e.count).for_each(|i| {
                mapped.insert(e.start + i, e.block + i);
            });
        }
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
                inode.set_blocks(list.iter().map(|e| e.count).sum::<u64>() + tree + attributes);
                inode.set_size(size);
            }
        }
        for (&offset, &block) in &mapped {
            self.free(block, 1, inode.number, offset)?;
        }
        inode.touch(true);
        Ok(())
    }

    /// Stages the blocks, each where it was or in a new one; what stays in `mapped` is no longer needed.
    fn place_directory(
        &mut self,
        owner: u64,
        blocks: Vec<dirbuild::DirBlock>,
        mapped: &mut BTreeMap<u64, u64>,
    ) -> Result<Vec<Extent>> {
        let mut list: Vec<Extent> = Vec::new();
        let mut near = (owner >> self.fs.inop_blk_log) >> self.fs.ag_blk_log << self.fs.ag_blk_log;
        for mut block in blocks {
            let fsblock = match mapped.remove(&block.offset) {
                Some(b) => b,
                None => self.alloc(near, 1, owner, block.offset)?.0,
            };
            near = fsblock + 1;
            let position = self.fs.block_offset(fsblock)?;
            put64(&mut block.data, block.address_at, position / 512);
            // keep the log position of a block that was one of this kind
            let old = self.read(position, block.data.len())?;
            let lsn = block.address_at + 8;
            if old[block.address_at..lsn] == block.data[block.address_at..lsn] {
                block.data[lsn..lsn + 8].copy_from_slice(&old[lsn..lsn + 8]);
            }
            stamp(&mut block.data, block.crc_at);
            self.stage(position, block.data);
            match list.last_mut() {
                Some(e) if e.start + e.count == block.offset && e.block + e.count == fsblock => e.count += 1,
                _ => list.push(Extent { start: block.offset, block: fsblock, count: 1, unwritten: false }),
            }
        }
        if list.windows(2).any(|w| w[0].start >= w[1].start) {
            list.sort_by_key(|e| e.start);
        }
        Ok(list)
    }
}
