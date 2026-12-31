//! A version 3 inode being changed.

use super::{Txn, put16, put32, put64, stamp, verify};
use crate::block::Result;
use crate::xfs::{BAD, Extent, Inode, TYPE_DIR, TYPE_MASK, be16, be32, be64};
use alloc::vec::Vec;

const CORE: usize = 176;
const BIGTIME: u64 = 1 << 3;
/// An inode of the file system itself, in the metadata directory.
const METADATA: u64 = 1 << 5;
pub const NREXT64: u64 = 1 << 4;
pub const LOCAL: u8 = 1;
pub const EXTENTS: u8 = 2;
pub const BTREE: u8 = 3;

pub struct Dinode {
    pub number: u64,
    pub raw: Vec<u8>,
}

impl Dinode {
    pub fn mode(&self) -> u16 {
        be16(&self.raw, 2).unwrap_or(0)
    }
    pub fn is_dir(&self) -> bool {
        self.mode() & TYPE_MASK == TYPE_DIR
    }
    pub fn links(&self) -> u32 {
        be32(&self.raw, 16).unwrap_or(0)
    }
    pub fn set_links(&mut self, links: u32) {
        put32(&mut self.raw, 16, links);
    }
    pub fn size(&self) -> u64 {
        be64(&self.raw, 56).unwrap_or(0)
    }
    pub fn set_size(&mut self, size: u64) {
        put64(&mut self.raw, 56, size);
    }
    pub fn blocks(&self) -> u64 {
        be64(&self.raw, 64).unwrap_or(0)
    }
    pub fn set_blocks(&mut self, blocks: u64) {
        put64(&mut self.raw, 64, blocks);
    }
    /// The block count: the extents of the data fork, the blocks of its tree and what the attribute fork holds.
    pub fn set_fork_blocks(&mut self, list: &[Extent], tree: u64, attributes: u64) -> Result<()> {
        let data = list.iter().try_fold(tree, |sum, e| sum.checked_add(e.count));
        let all = data.and_then(|sum| sum.checked_add(attributes)).ok_or("damaged XFS: the block count is wrong")?;
        self.set_blocks(all);
        Ok(())
    }
    /// A file whose content or size changes loses set-user-ID, and set-group-ID if its group may run it (as Linux).
    pub fn drop_privileges(&mut self) {
        let mut mode = self.mode() & !0o4000;
        if mode & 0o010 != 0 {
            mode &= !0o2000;
        }
        put16(&mut self.raw, 2, mode);
    }
    pub fn format(&self) -> u8 {
        self.raw[5]
    }
    pub fn attr_format(&self) -> u8 {
        self.raw[83]
    }
    fn flags2(&self) -> u64 {
        be64(&self.raw, 120).unwrap_or(0)
    }

    /// Refuses files marked immutable or append only.
    pub fn changeable(&self) -> Result<()> {
        if be16(&self.raw, 90)? & 0x18 != 0 {
            return Err("XFS: the file or folder is marked immutable or append-only");
        }
        Ok(())
    }

    /// Where the data fork and the attribute fork lie in the inode.
    pub fn data_fork(&self) -> core::ops::Range<usize> {
        let end = match self.raw[82] {
            0 => self.raw.len(),
            off => (CORE + off as usize * 8).min(self.raw.len()),
        };
        CORE..end
    }
    pub fn attr_fork(&self) -> core::ops::Range<usize> {
        self.data_fork().end..self.raw.len()
    }
    /// The attribute fork starts `border` times 8 bytes behind the core. The caller stores both forks anew.
    pub fn set_border(&mut self, border: u8) {
        self.raw[82] = border;
    }

    pub fn extent_count(&self) -> u64 {
        if self.flags2() & NREXT64 != 0 {
            be64(&self.raw, 24).unwrap_or(0)
        } else {
            be32(&self.raw, 76).unwrap_or(0) as u64
        }
    }
    pub fn attr_extent_count(&self) -> u32 {
        if self.flags2() & NREXT64 != 0 {
            be32(&self.raw, 76).unwrap_or(0)
        } else {
            be16(&self.raw, 80).unwrap_or(0) as u32
        }
    }
    fn set_extent_count(&mut self, count: u64) {
        if self.flags2() & NREXT64 != 0 {
            put64(&mut self.raw, 24, count);
        } else {
            put32(&mut self.raw, 76, count as u32);
        }
    }

    /// As the reader sees it, for walking the extents.
    pub fn view(&self) -> Inode {
        Inode {
            number: self.number,
            mode: self.mode(),
            size: self.size(),
            format: self.format(),
            extents: self.extent_count(),
            fork: self.raw[self.data_fork()].to_vec(),
        }
    }

    /// Puts `data` into the data fork (local format).
    pub fn set_local(&mut self, data: &[u8]) -> Result<()> {
        let fork = self.data_fork();
        if data.len() > fork.len() {
            return Err(BAD);
        }
        self.raw[fork.clone()].fill(0);
        self.raw[fork.start..fork.start + data.len()].copy_from_slice(data);
        self.raw[5] = LOCAL;
        self.set_extent_count(0);
        Ok(())
    }

    /// Stores the extents (sorted by file block) in the data fork; they have to fit (`Txn::store_extents`).
    pub fn set_extents(&mut self, list: &[Extent]) -> Result<()> {
        if list.len() * 16 > self.data_fork().len() {
            return Err(BAD);
        }
        let records: Vec<u8> = list.iter().flat_map(super::bmbt::record).collect();
        self.set_root(&records, EXTENTS, list.len() as u64);
        Ok(())
    }

    /// Fills the data fork (`content` fits in it): an extent list or the root of an extent tree.
    pub fn set_root(&mut self, content: &[u8], format: u8, extents: u64) {
        let fork = self.data_fork();
        self.raw[fork.clone()].fill(0);
        self.raw[fork.start..fork.start + content.len()].copy_from_slice(content);
        self.raw[5] = format;
        self.set_extent_count(extents);
    }

    fn now(&self) -> [u8; 8] {
        let now = crate::clock::unix_time();
        if self.flags2() & BIGTIME != 0 {
            (now.saturating_add(2_147_483_648).saturating_mul(1_000_000_000)).to_be_bytes()
        } else {
            (now << 32).to_be_bytes()
        }
    }

    /// Stamps the change times; `content`: the data changed, too.
    pub fn touch(&mut self, content: bool) {
        let now = self.now();
        if content {
            self.raw[40..48].copy_from_slice(&now);
        }
        self.raw[48..56].copy_from_slice(&now);
        let changes = be64(&self.raw, 104).unwrap_or(0).wrapping_add(1);
        put64(&mut self.raw, 104, changes);
    }
}

impl Txn<'_> {
    /// The block an inode lies in: its position, its content as it is now and where in it the inode starts. Inodes are
    /// logged by whole blocks, which Linux checks as inode buffers and writes at once.
    fn inode_block(&self, number: u64) -> Result<(u64, Vec<u8>, usize)> {
        let position = self.fs.inode_offset(number)?;
        let start = position - position % self.fs.block_size;
        let block = self.read(start, self.fs.block_size as usize)?;
        Ok((start, block, (position - start) as usize))
    }

    fn verified(&self, number: u64) -> Result<Dinode> {
        let (_, block, at) = self.inode_block(number)?;
        let raw = block.get(at..at + self.fs.inode_size).ok_or(BAD)?.to_vec();
        if be16(&raw, 0)? != 0x494E || raw[4] != 3 || be64(&raw, 152)? != number || raw[160..176] != self.geo.uuid {
            return Err("damaged XFS: bad inode");
        }
        verify(&raw, 100)?;
        Ok(Dinode { number, raw })
    }

    /// An inode that is in use.
    pub fn dinode(&self, number: u64) -> Result<Dinode> {
        let inode = self.verified(number)?;
        if inode.mode() == 0 || inode.data_fork().is_empty() {
            return Err("damaged XFS: bad inode");
        }
        if inode.flags2() & METADATA != 0 {
            return Err("damaged XFS: a name leads to a file of the file system itself");
        }
        Ok(inode)
    }

    pub fn put_inode(&mut self, mut inode: Dinode) -> Result<()> {
        stamp(&mut inode.raw, 100);
        let (position, mut block, at) = self.inode_block(inode.number)?;
        block[at..at + inode.raw.len()].copy_from_slice(&inode.raw);
        self.stage(position, block);
        Ok(())
    }

    /// A new inode in a free slot; owner and group come from the folder it is made in.
    pub fn new_inode(&mut self, number: u64, mode: u16, parent: &Dinode) -> Result<Dinode> {
        let old = self.verified(number)?;
        if old.mode() != 0 {
            return Err("damaged XFS: a free inode is in use");
        }
        let old = be32(&old.raw, 92)?;
        let mut inode = Dinode { number, raw: alloc::vec![0u8; self.fs.inode_size] };
        let raw = &mut inode.raw;
        put16(raw, 0, 0x494E);
        put16(raw, 2, mode);
        raw[4] = 3;
        raw[5] = EXTENTS;
        raw[8..16].copy_from_slice(&parent.raw[8..16]); // owner and group
        put32(raw, 16, 1);
        raw[83] = EXTENTS;
        put32(raw, 92, old.wrapping_add(1));
        put32(raw, 96, u32::MAX);
        put64(raw, 120, self.new_flags2());
        put64(raw, 152, number);
        raw[160..176].copy_from_slice(&self.geo.uuid);
        let now = inode.now();
        for at in [32, 40, 48, 144] {
            inode.raw[at..at + 8].copy_from_slice(&now);
        }
        Ok(inode)
    }

    fn new_flags2(&self) -> u64 {
        let time = if self.geo.bigtime { BIGTIME } else { 0 };
        time | if self.geo.nrext64 { NREXT64 } else { 0 }
    }

    /// Turns an inode into a free one.
    pub fn drop_inode(&mut self, inode: Dinode) -> Result<()> {
        let mut free = Dinode { number: inode.number, raw: alloc::vec![0u8; self.fs.inode_size] };
        put16(&mut free.raw, 0, 0x494E);
        free.raw[4] = 3;
        free.raw[5] = EXTENTS;
        free.raw[83] = EXTENTS;
        put32(&mut free.raw, 92, be32(&inode.raw, 92)?.wrapping_add(1));
        put32(&mut free.raw, 96, u32::MAX);
        free.raw[104..120].copy_from_slice(&inode.raw[104..120]); // change counter and log position
        // no reflink or other flags of the old file stay
        put64(&mut free.raw, 120, self.new_flags2());
        free.raw[144..152].copy_from_slice(&inode.raw[144..152]); // created
        put64(&mut free.raw, 152, inode.number);
        free.raw[160..176].copy_from_slice(&self.geo.uuid);
        self.free_inode(inode.number)?;
        self.put_inode(free)
    }
}
