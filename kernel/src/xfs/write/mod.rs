//! Changing an XFS volume (version 5 only). Every operation is one transaction: the metadata it changes is collected
//! in memory, written to the log as one physical redo transaction (the block images, as Linux's buffer log items),
//! then written in place, and the log is closed with an unmount record. A crash in between leaves a log that Linux
//! replays at the next mount (DerpOS then refuses to write until that happened): the operation is there as a whole or
//! not at all. File data and new inode chunks go to blocks that are free before the transaction, ahead of the log.
//! Nothing freed by a transaction is given out again within it.

mod ag;
mod agcommit;
mod bmbt;
mod btree;
mod dir;
mod dirbuild;
mod file;
mod guard;
mod ialloc;
pub mod inode;
mod logrec;
pub mod names;
mod parent;
mod refcount;

use super::{Xfs, be16, be32, be64};
use crate::block::Result;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

pub const INCOMPAT_EXCHRANGE: u32 = 0x40;
const INCOMPAT_PARENT: u32 = 0x80;
const INCOMPAT_METADIR: u32 = 0x100;
/// The biggest change one transaction takes, as a part of the log.
const LOG_SHARE: u64 = 4;
/// The directory block size that is written: the one mkfs.xfs chooses for blocks of up to 4 KiB. With smaller
/// filesystem blocks a directory block is several of them.
/// Directory block sizes written. A larger block does not fit into one log record as DerpOS writes them.
const DIR_BLOCKS: core::ops::RangeInclusive<u64> = 4096..=16384;

/// What writing needs from the superblock.
pub struct Geometry {
    /// Stamped into metadata blocks (`sb_meta_uuid` where the volume has one).
    pub uuid: [u8; 16],
    /// Stamped into log records.
    pub log_uuid: [u8; 16],
    pub sector: usize,
    pub sparse: bool,
    pub bigtime: bool,
    pub nrext64: bool,
    pub finobt: bool,
    pub rmapbt: bool,
    pub reflink: bool,
    pub inobtcount: bool,
    /// Every name of a file is also an attribute of it (parent.rs).
    pub parent: bool,
    /// Alignment of inode chunks in blocks.
    pub inode_align: u32,
    pub log_start: u64,
    pub log_blocks: u32,
    pub log_sector: usize,
}

/// Puts the CRC32C of `data` (computed with the field zeroed) at `at`.
pub fn stamp(data: &mut [u8], at: usize) {
    data[at..at + 4].fill(0);
    let crc = crate::crc32c::crc32c(data);
    data[at..at + 4].copy_from_slice(&crc.to_le_bytes());
}

pub fn verify(data: &[u8], at: usize) -> Result<()> {
    let stored = data.get(at..at + 4).ok_or(super::BAD)?;
    let crc = crate::crc32c::update(crate::crc32c::update(!0, &data[..at]), &[0; 4]);
    if (!crate::crc32c::update(crc, &data[at + 4..])).to_le_bytes() != stored {
        return Err("damaged XFS: a checksum does not match");
    }
    Ok(())
}

pub fn put16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_be_bytes());
}
pub fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_be_bytes());
}
pub fn put64(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_be_bytes());
}

/// Blocks to give back when the transaction is written.
pub struct Freed {
    pub fsblock: u64,
    pub count: u32,
    pub owner: u64,
    /// File block and fork flags, as the reverse map stores them.
    pub offset: u64,
}

pub struct Txn<'a> {
    pub fs: &'a Xfs,
    pub geo: &'a Geometry,
    /// Metadata images by byte position, one per on-disk structure.
    staged: BTreeMap<u64, Vec<u8>>,
    /// Positions of staged pieces that are only a part of their structure: logged without a type.
    pieces: BTreeSet<u64>,
    /// Contents of newly allocated blocks, written before the log.
    direct: Vec<(u64, Vec<u8>)>,
    pub ags: BTreeMap<u64, ag::Ag>,
    pub freed: Vec<Freed>,
    pub inodes_added: i64,
    pub inodes_free: i64,
    blocks_free: i64,
}

impl<'a> Txn<'a> {
    pub fn new(fs: &'a Xfs, geo: &'a Geometry) -> Txn<'a> {
        Txn {
            fs,
            geo,
            staged: BTreeMap::new(),
            pieces: BTreeSet::new(),
            direct: Vec::new(),
            ags: BTreeMap::new(),
            freed: Vec::new(),
            inodes_added: 0,
            inodes_free: 0,
            blocks_free: 0,
        }
    }

    /// Byte position of a block of an allocation group.
    pub fn position(&self, ag: u64, block: u32) -> Result<u64> {
        if ag >= self.fs.ag_count || block as u64 >= self.fs.ag_blocks {
            return Err("damaged XFS: block out of range");
        }
        Ok((ag * self.fs.ag_blocks + block as u64) * self.fs.block_size)
    }

    /// A metadata structure as it is after the changes so far.
    pub fn read(&self, position: u64, length: usize) -> Result<Vec<u8>> {
        if let Some(data) = self.staged.get(&position)
            && data.len() == length
        {
            return Ok(data.clone());
        }
        // a new block that is only queued for writing so far
        for (at, data) in &self.direct {
            if position >= *at && position + length as u64 <= *at + data.len() as u64 {
                let from = (position - at) as usize;
                return Ok(data[from..from + length].to_vec());
            }
        }
        let mut data = alloc::vec![0; length];
        self.fs.read_raw(position, &mut data)?;
        Ok(data)
    }

    pub fn stage(&mut self, position: u64, data: Vec<u8>) {
        self.pieces.remove(&position);
        self.staged.insert(position, data);
    }

    /// Stages one filesystem block of a structure that lies in separate blocks. Recovery would check a typed buffer
    /// as a whole structure (and give its first block the checksum of that block alone), so it gets no type.
    pub fn stage_piece(&mut self, position: u64, data: Vec<u8>) {
        self.stage(position, data);
        self.pieces.insert(position);
    }

    pub fn write_new(&mut self, position: u64, data: Vec<u8>) {
        self.direct.push((position, data));
    }

    /// Takes the superblock counters along.
    fn superblock(&mut self) -> Result<()> {
        if self.inodes_added == 0 && self.inodes_free == 0 && self.blocks_free == 0 {
            return Ok(());
        }
        let mut sb = self.read(0, self.geo.sector)?;
        verify(&sb, 224)?;
        for (at, change) in [(128, self.inodes_added), (136, self.inodes_free), (144, self.blocks_free)] {
            let value = be64(&sb, at)?.checked_add_signed(change).ok_or("damaged XFS: bad counters")?;
            put64(&mut sb, at, value);
        }
        stamp(&mut sb, 224);
        self.stage(0, sb);
        Ok(())
    }

    /// Writes the transaction. Nothing reaches the disk before the last check has passed.
    pub fn commit(mut self, head: &mut super::log::Head) -> Result<()> {
        agcommit::finish(&mut self)?;
        self.superblock()?;
        let mut changed = Vec::new();
        for (position, data) in core::mem::take(&mut self.staged) {
            let mut old = alloc::vec![0; data.len()];
            self.fs.read_raw(position, &mut old)?;
            if old != data {
                changed.push((position, data));
            }
        }
        let bytes: u64 = changed.iter().map(|(_, data)| data.len() as u64 + 1024).sum();
        if bytes > self.geo.log_blocks as u64 * self.fs.block_size / LOG_SHARE {
            return Err("XFS: this change is too large for the log");
        }
        let volume = &self.fs.volume;
        for (position, data) in &self.direct {
            self.fs.write_raw(*position, data)?;
        }
        volume.flush()?;
        if changed.is_empty() {
            return Ok(());
        }
        let log = logrec::Log::new(self.fs, self.geo)?;
        log.transaction(head, &changed, &self.pieces)?;
        volume.flush()?;
        for (position, data) in &changed {
            self.fs.write_raw(*position, data)?;
        }
        volume.flush()?;
        log.unmount(head)?;
        volume.flush()
    }
}

/// The geometry for writing, or why the volume is only read. `sb` is the first sector.
pub fn geometry(sb: &[u8]) -> Result<Geometry> {
    const REFUSED: &str = "XFS has features that DerpOS cannot write safely (mount without -w)";
    let (version, incompat, ro_compat) = (be16(sb, 100)?, be32(sb, 216)?, be32(sb, 212)?);
    if version & 0xF != 5 {
        return Err("XFS version 4 is read only (mount without -w)");
    }
    let known = super::INCOMPAT_FTYPE
        | super::INCOMPAT_SPINODES
        | super::INCOMPAT_META_UUID
        | super::INCOMPAT_BIGTIME
        | super::INCOMPAT_NREXT64
        | INCOMPAT_EXCHRANGE
        | INCOMPAT_PARENT
        | INCOMPAT_METADIR;
    let (block, inode, sector) = (be32(sb, 4)?, be16(sb, 104)?, be16(sb, 102)? as usize);
    let log_sector = (be16(sb, 194)? as usize).max(512);
    // ascii-ci names, quotas, a realtime device, an unfinished mkfs, other directory and block sizes
    if incompat & !known != 0
        || incompat & super::INCOMPAT_FTYPE == 0
        || ro_compat & !0xF != 0
        || be32(sb, 220)? != 0
        || version & 0x4000 != 0
        || be16(sb, 176)? != 0
        || be64(sb, 16)? != 0
        || sb[126] != 0
        || incompat & INCOMPAT_METADIR != 0 && (be32(sb, 272)? != 0 || be64(sb, 24)? != 0)
        || !matches!(block, 1024 | 2048 | 4096)
        || sb[192] > 4
        || !DIR_BLOCKS.contains(&((block as u64) << sb[192]))
        || inode < 512
        || !inode.is_power_of_two()
        || inode as u32 > block
        || sb[123] as u32 != (block / (inode as u32).max(1)).trailing_zeros()
        || !matches!(sector, 512 | 4096)
        || sector > block as usize
        || !matches!(log_sector, 512 | 4096)
    {
        return Err(REFUSED);
    }
    let log_uuid: [u8; 16] = sb[32..48].try_into().map_err(|_| super::BAD)?;
    let meta = incompat & super::INCOMPAT_META_UUID != 0;
    let uuid = if meta { sb[248..264].try_into().map_err(|_| super::BAD)? } else { log_uuid };
    let chunk = 64 * inode as u32 / block;
    let align = be32(sb, 180)?.max(chunk).max(1);
    if !align.is_power_of_two() || align > 1 << 10 {
        return Err(REFUSED);
    }
    Ok(Geometry {
        uuid,
        log_uuid,
        sector,
        sparse: incompat & super::INCOMPAT_SPINODES != 0,
        bigtime: incompat & super::INCOMPAT_BIGTIME != 0,
        nrext64: incompat & super::INCOMPAT_NREXT64 != 0,
        finobt: ro_compat & 1 != 0,
        rmapbt: ro_compat & 2 != 0,
        reflink: ro_compat & 4 != 0,
        inobtcount: ro_compat & 8 != 0,
        parent: incompat & INCOMPAT_PARENT != 0,
        inode_align: align,
        log_start: be64(sb, 48)?,
        log_blocks: be32(sb, 96)?,
        log_sector,
    })
}

/// The parts of writing that work without a disk.
pub fn selftest() -> bool {
    let mut sector = [3u8; 512];
    stamp(&mut sector, 224);
    let good = verify(&sector, 224).is_ok();
    sector[0] ^= 1;
    good && verify(&sector, 224).is_err() && refcount::selftest() && dirbuild::selftest()
}
