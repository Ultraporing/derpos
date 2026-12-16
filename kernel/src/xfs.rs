//! XFS (versions 4 and 5), read, and write of existing files that fit in the blocks they already have. Offsets follow the kernel.org XFS
//! documentation: all values are big endian. Files and directories in the
//! formats mkfs.xfs makes (local, extent list, B+tree fork; short form, block,
//! leaf and node directories). Checksums are not verified. A dirty log is not
//! replayed: mount only volumes that were unmounted cleanly. Every value read
//! from the disk is untrusted.

mod dir;
mod extents;
mod fs_impl;
pub mod log;

use crate::block::Result;
use crate::fs::FileSystem;
use crate::fs::Walk;
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_DIR_BYTES: u64 = 16 * 1024 * 1024;
const BAD: &str = "damaged XFS filesystem";

const TYPE_MASK: u16 = 0xF000;
const TYPE_DIR: u16 = 0x4000;
const TYPE_FILE: u16 = 0x8000;
const TYPE_LINK: u16 = 0xA000;

// features_incompat (version 5)
const INCOMPAT_FTYPE: u32 = 0x1;
const INCOMPAT_SPINODES: u32 = 0x2;
const INCOMPAT_META_UUID: u32 = 0x4;
const INCOMPAT_BIGTIME: u32 = 0x8;
const INCOMPAT_NREXT64: u32 = 0x20;
const SUPPORTED_INCOMPAT: u32 =
    INCOMPAT_FTYPE | INCOMPAT_SPINODES | INCOMPAT_META_UUID | INCOMPAT_BIGTIME | INCOMPAT_NREXT64;

fn be16(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(b.get(at..at + 2).ok_or(BAD)?.try_into().unwrap()))
}
fn be32(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap()))
}
fn be64(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(b.get(at..at + 8).ok_or(BAD)?.try_into().unwrap()))
}

struct Xfs {
    volume: Volume,
    block_size: u64,
    ag_blocks: u64,
    ag_count: u64,
    ag_blk_log: u32,
    inop_blk_log: u32,
    inode_size: usize,
    dir_blk_log: u32,
    root: u64,
    v5: bool,
    ftype: bool,
    nrext64: bool,
    writable: bool,
    sector: u64,
    reflink: bool,
    /// The file read last: a file read in pieces is looked up once. Cleared by every change.
    last: Option<(String, Inode, u64)>, // with `Volume::writes` at the lookup
}

/// A piece of a file: logical block, physical (filesystem) block, length, written or not.
#[derive(Clone, Copy)]
struct Extent {
    start: u64,
    block: u64,
    count: u64,
    unwritten: bool,
}

struct Inode {
    number: u64,
    mode: u16,
    size: u64,
    format: u8,
    extents: u64,
    fork: Vec<u8>,
}

impl Xfs {
    /// Byte position of a filesystem block number (allocation group and block in the group).
    fn block_offset(&self, fsblock: u64) -> Result<u64> {
        let (ag, block) = (fsblock >> self.ag_blk_log, fsblock & ((1u64 << self.ag_blk_log) - 1));
        if ag >= self.ag_count || block >= self.ag_blocks {
            return Err("damaged XFS: block out of range");
        }
        Ok((ag * self.ag_blocks + block) * self.block_size)
    }

    fn read_raw(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        // the volume reads whole 512 byte sectors
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let sectors = (skip + out.len()).div_ceil(512);
        let mut buffer = alloc::vec![0u8; sectors * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    fn log_is_clean(&self, start: u64, blocks: u64) -> bool {
        let Ok(base) = self.block_offset(start) else { return false };
        let read = |i: u64| {
            let mut block = [0u8; 512];
            self.read_raw(base + i * 512, &mut block).ok().map(|()| block)
        };
        log::clean(blocks.saturating_mul(self.block_size) / 512, read) == Some(true)
    }

    fn block(&self, fsblock: u64) -> Result<Vec<u8>> {
        let mut data = alloc::vec![0u8; self.block_size as usize];
        self.read_raw(self.block_offset(fsblock)?, &mut data)?;
        Ok(data)
    }

    /// Byte position of an inode on the volume.
    fn inode_offset(&self, number: u64) -> Result<u64> {
        let offset_bits = self.inop_blk_log;
        let ag = number >> (self.ag_blk_log + offset_bits);
        let block = (number >> offset_bits) & ((1u64 << self.ag_blk_log) - 1);
        let slot = number & ((1u64 << offset_bits) - 1);
        if ag >= self.ag_count || block >= self.ag_blocks {
            return Err("damaged XFS: inode out of range");
        }
        Ok((ag * self.ag_blocks + block) * self.block_size + slot * self.inode_size as u64)
    }

    /// Writes bytes at any position: the sectors around them are read and written back.
    fn write_raw(&self, offset: u64, data: &[u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let sectors = (skip + data.len()).div_ceil(512);
        let mut buffer = alloc::vec![0u8; sectors * 512];
        if skip != 0 || data.len() % 512 != 0 {
            self.volume.read(first, &mut buffer)?;
        }
        buffer[skip..skip + data.len()].copy_from_slice(data);
        self.volume.write(first, &buffer)
    }

    fn inode(&self, number: u64) -> Result<Inode> {
        let offset = self.inode_offset(number)?;
        let mut raw = alloc::vec![0u8; self.inode_size];
        self.read_raw(offset, &mut raw)?;
        if be16(&raw, 0)? != 0x494E {
            return Err("damaged XFS: bad inode");
        }
        let version = raw[4];
        let core = match version {
            1 | 2 => 100,
            3 => 176,
            _ => return Err("unsupported XFS inode version"),
        };
        let fork_start = core;
        let fork_end = if raw[82] != 0 { (raw[82] as usize * 8 + core).min(self.inode_size) } else { self.inode_size };
        let extents = if self.nrext64 { be64(&raw, 24)? } else { be32(&raw, 76)? as u64 };
        Ok(Inode {
            number,
            mode: be16(&raw, 2)?,
            format: raw[5],
            size: be64(&raw, 56)?,
            extents,
            fork: raw.get(fork_start..fork_end).ok_or(BAD)?.to_vec(),
        })
    }

    /// Could one of these blocks be shared by another file? Only if the volume has reflinks and the allocation group
    /// has a reference count B+tree with records.
    fn shared(&self, plan: &[(u64, u64)]) -> Result<bool> {
        if !self.reflink {
            return Ok(false);
        }
        let mut seen = Vec::new();
        for &(block, _) in plan {
            let ag = block >> self.ag_blk_log;
            if seen.contains(&ag) {
                continue;
            }
            seen.push(ag);
            let mut agf = [0u8; 0x60];
            self.read_raw(ag * self.ag_blocks * self.block_size + self.sector, &mut agf)?;
            if be32(&agf, 0)? != 0x58414746 {
                return Err("damaged XFS: bad allocation group header");
            }
            let (root, level) = (be32(&agf, 0x58)? as u64, be32(&agf, 0x5C)?);
            if level == 0 {
                continue;
            }
            let header = self.block(ag << self.ag_blk_log | root)?;
            if level != 1 || be16(&header, 4)? != 0 || be16(&header, 6)? != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Sets the size of an inode and its times; a version 3 inode gets a new checksum.
    fn set_size(&self, number: u64, size: u64) -> Result<()> {
        let offset = self.inode_offset(number)?;
        let mut raw = alloc::vec![0u8; self.inode_size];
        self.read_raw(offset, &mut raw)?;
        if be16(&raw, 0)? != 0x494E {
            return Err("damaged XFS: bad inode");
        }
        raw[56..64].copy_from_slice(&size.to_be_bytes());
        let now = crate::clock::unix_time();
        let bigtime = raw[4] == 3 && be64(&raw, 120)? & 8 != 0;
        for at in [40usize, 48] {
            if bigtime {
                raw[at..at + 8].copy_from_slice(&((now + 2_147_483_648) * 1_000_000_000).to_be_bytes());
            } else {
                raw[at..at + 4].copy_from_slice(&(now as u32).to_be_bytes());
                raw[at + 4..at + 8].copy_from_slice(&0u32.to_be_bytes());
            }
        }
        if raw[4] == 3 {
            let changes = be64(&raw, 104)?.wrapping_add(1);
            raw[104..112].copy_from_slice(&changes.to_be_bytes());
            raw[100..104].copy_from_slice(&[0; 4]);
            let crc = crate::crc32c::crc32c(&raw);
            raw[100..104].copy_from_slice(&crc.to_le_bytes());
        }
        self.write_raw(offset, &raw)
    }

    fn lookup(&self, path: &str) -> Result<Inode> {
        let mut inode = self.inode(self.root)?;
        let mut walk = Walk::new(self.root);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if inode.mode & TYPE_MASK != TYPE_DIR {
                return Err("not a directory");
            }
            let number = self.entries(&inode)?.into_iter().find(|(name, _)| name == part).ok_or("not found")?.1;
            walk.enter(number)?;
            inode = self.inode(number)?;
        }
        Ok(inode)
    }

    fn link_target(&self, inode: &Inode) -> String {
        self.content(inode, 4096, u64::MAX).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()
    }
}

/// Ok(None) means "this is not XFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 16 {
        return Ok(None);
    }
    let mut sb = [0u8; 512];
    volume.read(0, &mut sb)?;
    if &sb[0..4] != b"XFSB" {
        return Ok(None);
    }
    let (block_size, version) = (be32(&sb, 4)? as u64, be16(&sb, 0x64)? & 0xF);
    let (ag_blocks, ag_count) = (be32(&sb, 0x54)? as u64, be32(&sb, 0x58)? as u64);
    let (inode_size, inop_blk_log, ag_blk_log) = (be16(&sb, 0x68)? as usize, sb[0x7B] as u32, sb[0x7C] as u32);
    let (v5, mut ftype, mut nrext64) = (version == 5, false, false);
    if version != 4 && version != 5 {
        return Err("unsupported XFS version");
    }
    if v5 {
        let incompat = be32(&sb, 0xD8)?;
        if incompat & !SUPPORTED_INCOMPAT != 0 {
            return Err("unsupported XFS features");
        }
        ftype = incompat & INCOMPAT_FTYPE != 0;
        nrext64 = incompat & INCOMPAT_NREXT64 != 0;
        if incompat & INCOMPAT_SPINODES != 0 && ag_blocks == 0 {
            return Err(BAD);
        }
    } else if be16(&sb, 0x64)? & 0x8000 != 0 {
        ftype = be32(&sb, 0xC8)? & 0x200 != 0;
    }
    if !(512..=65536).contains(&block_size)
        || !block_size.is_power_of_two()
        || ag_blocks == 0
        || ag_count == 0
        || ag_count > 1 << 20
        || !(256..=2048).contains(&inode_size)
        || ag_blk_log > 32
        || inop_blk_log > 16
        || (1u64 << ag_blk_log) < ag_blocks
        || sb[0x78] as u64 != block_size.trailing_zeros() as u64
        || sb[0xC0] > 16
        || (block_size << sb[0xC0]) > 1 << 26
        // every byte position is computed as (group * blocks + block) * block size
        || ag_count.checked_mul(ag_blocks).and_then(|b| b.checked_mul(block_size)).is_none_or(|b| b >= 1 << 62)
    {
        return Err("damaged XFS superblock");
    }
    if be64(&sb, 0x30)? == 0 {
        return Err("XFS with an external log is not supported");
    }
    let (mut reflink, mut ro_compat) = (false, 0);
    if v5 {
        ro_compat = be32(&sb, 0xD4)?;
        reflink = ro_compat & 0x4 != 0;
    }
    if writable && (ro_compat & !0xF != 0 || (v5 && be32(&sb, 0xDC)? != 0)) {
        return Err("XFS has features that DerpOS cannot write safely (mount without -w)");
    }
    let xfs = Xfs {
        writable,
        sector: be16(&sb, 0x66)?.max(512) as u64,
        reflink,
        last: None,
        volume: volume.clone(),
        block_size,
        ag_blocks,
        ag_count,
        ag_blk_log,
        inop_blk_log,
        inode_size,
        dir_blk_log: sb[0xC0] as u32,
        root: be64(&sb, 0x38)?,
        v5,
        ftype,
        nrext64,
    };
    if xfs.inode(xfs.root)?.mode & TYPE_MASK != TYPE_DIR {
        return Err("damaged XFS: no root directory");
    }
    // writing under a log that is replayed later would be undone, or worse
    if writable && !xfs.log_is_clean(be64(&sb, 0x30)?, be32(&sb, 0x60)? as u64) {
        return Err("the log holds changes that are not written yet (unmount it cleanly in Linux, or no -w)");
    }
    Ok(Some(Box::new(xfs)))
}
