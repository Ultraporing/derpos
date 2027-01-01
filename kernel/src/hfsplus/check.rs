//! What a volume has to be before DerpOS writes to it. Anything unusual is refused: a volume that stays read-only
//! loses nothing.

use super::node::{Tree, Which};
use super::{Fork, Hfs, be16, be32, data};
use crate::block::Result;

const LOCKS: u32 = 0x0080 | 0x8000;
/// Special files: (where the fork is in the volume header, its file id).
const SPECIAL: [(usize, u32); 5] = [(112, 6), (192, 3), (272, 4), (352, 8), (432, 7)];

impl Hfs {
    pub(super) fn check_writable(&mut self) -> Result<()> {
        self.check_locks()?;
        let version = be16(&self.header, 2)?;
        if version != if self.header[1] == b'X' { 5 } else { 4 } {
            return Err("unknown HFS+ version: read only");
        }
        self.check_size()?;
        self.check_special_files()?;
        self.check_tree(Which::Catalog, self.catalog.clone(), 0x6, 516)?;
        self.check_tree(Which::Extents, Fork::read(&self.header, 192)?, 0x2, 10)
    }

    pub(super) fn check_locks(&self) -> Result<()> {
        if be32(&self.header, 4)? & LOCKS != 0 {
            return Err("the HFS+ volume is locked (mount without -w)");
        }
        Ok(())
    }

    /// The volume fits the partition and both volume headers agree about it.
    pub(super) fn check_size(&self) -> Result<()> {
        let size = self.total_blocks * self.block_size;
        if size / 512 > self.volume.sectors || self.total_blocks * self.block_size < 8 * 1024 {
            return Err("damaged HFS+: the volume is bigger than its partition");
        }
        let mut alternate = alloc::vec![0u8; 512];
        self.volume.read(self.volume.sectors - 2, &mut alternate)?;
        if alternate[..4] != self.header[..4] || alternate[40..48] != self.header[40..48] {
            return Err("HFS+: the second volume header is missing or differs: check the volume with fsck.hfsplus");
        }
        Ok(())
    }

    /// The files of the file system lie inside the volume, apart from each other, and are marked as used.
    fn check_special_files(&mut self) -> Result<()> {
        let size = self.total_blocks * self.block_size;
        // the boot blocks and the volume header in front, the second header at the end
        let mut areas =
            alloc::vec![(0, 1536u64.div_ceil(self.block_size)), ((size - 1024) / self.block_size, self.total_blocks),];
        let alternate = (self.volume.sectors - 2) * 512 / self.block_size;
        if alternate < areas[1].0 {
            areas.push((alternate, alternate + 1));
        }
        let extents_tree = self.extents_tree()?;
        for (at, id) in SPECIAL {
            let inline = Fork::read(&self.header, at)?;
            let fork = self.complete(&inline, id, data::DATA, &extents_tree)?;
            if fork.mapped() != fork.blocks || fork.blocks.saturating_mul(self.block_size) < fork.size {
                return Err("damaged HFS+: a file of the file system has the wrong size");
            }
            if id == 6 {
                if fork.size < self.total_blocks.div_ceil(8) {
                    return Err("damaged HFS+: the allocation file is too small");
                }
                self.bitmap = fork.clone();
            }
            for &(start, count) in &fork.extents {
                let (first, end) = (u64::from(start), u64::from(start) + u64::from(count));
                // the headers' blocks may be listed as part of nothing else
                if end > self.total_blocks || areas.iter().any(|&(a, b)| first < b && end > a) {
                    return Err("damaged HFS+: the files of the file system overlap");
                }
                areas.push((first, end));
            }
        }
        if let Some(journal) = &self.journal {
            for (first, end) in journal.areas(self.block_size) {
                if end > self.total_blocks || areas.iter().any(|&(a, b)| first < b && end > a) {
                    return Err("damaged HFS+: the journal lies in the files of the file system");
                }
                areas.push((first, end));
            }
        }
        for &(first, end) in &areas {
            self.all_used(first, end.min(self.total_blocks))?;
        }
        self.reserved = areas;
        Ok(())
    }

    fn all_used(&self, first: u64, end: u64) -> Result<()> {
        let mut block = first;
        let mut chunk = [0u8; 512];
        while block < end {
            let byte = block / 8;
            let length = ((end - 1) / 8 + 1 - byte).min(512) as usize;
            self.read_fork(&self.bitmap, byte, &mut chunk[..length])?;
            while block < end && block / 8 < byte + length as u64 {
                if chunk[(block / 8 - byte) as usize] & (0x80 >> (block % 8)) == 0 {
                    return Err("damaged HFS+: blocks of the file system are marked as free");
                }
                block += 1;
            }
        }
        Ok(())
    }

    /// The header node of a tree is one DerpOS can change: the key form and sizes of TN1150.
    fn check_tree(&self, which: Which, fork: Fork, attributes: u32, key_length: u16) -> Result<()> {
        let extents = self.extents_tree()?;
        let fork = self.complete(&fork, if which == Which::Catalog { 4 } else { 3 }, data::DATA, &extents)?;
        let tree: Tree = self.open_tree(which, fork)?;
        let head = self.head(&tree)?;
        let mut more = [0u8; 42];
        self.read_fork(&tree.fork, 14, &mut more)?;
        let size = tree.node_size as u64;
        if size < 4096
            || be16(&more, 20)? != key_length
            || be32(&more, 38)? & attributes != attributes
            || u64::from(head.total) * size != tree.fork.size
            || head.free > head.total
            || head.root >= head.total
        {
            return Err("unsupported or damaged HFS+ B-tree (mount without -w)");
        }
        Ok(())
    }
}
