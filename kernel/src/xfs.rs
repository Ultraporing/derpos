//! XFS, read only (versions 4 and 5). Offsets follow the kernel.org XFS
//! documentation: all values are big endian. Files and directories in the
//! formats mkfs.xfs makes (local, extent list, B+tree fork; short form, block,
//! leaf and node directories). Checksums are not verified. A dirty log is not
//! replayed: mount only volumes that were unmounted cleanly. Every value read
//! from the disk is untrusted.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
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
const SUPPORTED_INCOMPAT: u32 = INCOMPAT_FTYPE | INCOMPAT_SPINODES | INCOMPAT_META_UUID | INCOMPAT_BIGTIME | INCOMPAT_NREXT64;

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

    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        // the volume reads whole 512 byte sectors
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let sectors = (skip + out.len()).div_ceil(512);
        let mut buffer = alloc::vec![0u8; sectors * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    fn block(&self, fsblock: u64) -> Result<Vec<u8>> {
        let mut data = alloc::vec![0u8; self.block_size as usize];
        self.read_at(self.block_offset(fsblock)?, &mut data)?;
        Ok(data)
    }

    fn inode(&self, number: u64) -> Result<Inode> {
        let offset_bits = self.inop_blk_log;
        let ag = number >> (self.ag_blk_log + offset_bits);
        let block = (number >> offset_bits) & ((1u64 << self.ag_blk_log) - 1);
        let slot = number & ((1u64 << offset_bits) - 1);
        if ag >= self.ag_count || block >= self.ag_blocks {
            return Err("damaged XFS: inode out of range");
        }
        let offset = (ag * self.ag_blocks + block) * self.block_size + slot * self.inode_size as u64;
        let mut raw = alloc::vec![0u8; self.inode_size];
        self.read_at(offset, &mut raw)?;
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
            mode: be16(&raw, 2)?,
            format: raw[5],
            size: be64(&raw, 56)?,
            extents,
            fork: raw.get(fork_start..fork_end).ok_or(BAD)?.to_vec(),
        })
    }

    fn decode_extent(record: &[u8]) -> Result<Extent> {
        let (hi, lo) = (be64(record, 0)?, be64(record, 8)?);
        Ok(Extent {
            unwritten: hi >> 63 != 0,
            start: (hi >> 9) & ((1u64 << 54) - 1),
            block: ((hi & 0x1FF) << 43) | (lo >> 21),
            count: lo & 0x1F_FFFF,
        })
    }

    /// The extent list of a file, whatever the format of its fork.
    fn extent_list(&self, inode: &Inode) -> Result<Vec<Extent>> {
        let mut list = Vec::new();
        match inode.format {
            2 => {
                if inode.extents > 1 << 20 || inode.extents as usize * 16 > inode.fork.len() {
                    return Err(BAD);
                }
                for i in 0..inode.extents as usize {
                    list.push(Self::decode_extent(&inode.fork[i * 16..])?);
                }
            }
            3 => {
                let fork = &inode.fork;
                let (level, count) = (be16(fork, 0)? as u32, be16(fork, 2)? as usize);
                let max = (fork.len().saturating_sub(4)) / 16;
                if count > max {
                    return Err(BAD);
                }
                let mut pointers = Vec::new();
                for i in 0..count {
                    pointers.push(be64(fork, 4 + max * 8 + i * 8)?);
                }
                self.collect(level, &pointers, &mut list, 0)?;
            }
            _ => return Err("unsupported XFS fork format"),
        }
        list.sort_by_key(|e| e.start);
        Ok(list)
    }

    /// Walks the B+tree blocks below `pointers` (blocks at `level`) and gathers the extents.
    fn collect(&self, level: u32, pointers: &[u64], list: &mut Vec<Extent>, depth: u32) -> Result<()> {
        if depth > 8 || list.len() > 1 << 20 {
            return Err(BAD);
        }
        for &fsblock in pointers {
            let block = self.block(fsblock)?;
            let magic = be32(&block, 0)?;
            if magic != 0x424D4150 && magic != 0x424D4133 {
                return Err("damaged XFS: bad B+tree block");
            }
            let header = if self.v5 { 72 } else { 24 };
            let (node_level, count) = (be16(&block, 4)? as u32, be16(&block, 6)? as usize);
            if level == 0 || node_level != level - 1 {
                return Err(BAD);
            }
            if node_level == 0 {
                if header + count * 16 > block.len() {
                    return Err(BAD);
                }
                for i in 0..count {
                    list.push(Self::decode_extent(&block[header + i * 16..])?);
                }
            } else {
                let max = (block.len() - header) / 16;
                if count > max {
                    return Err(BAD);
                }
                let mut next = Vec::new();
                for i in 0..count {
                    next.push(be64(&block, header + max * 8 + i * 8)?);
                }
                self.collect(node_level, &next, list, depth + 1)?;
            }
        }
        Ok(())
    }

    /// The data of a file or directory: holes and unwritten extents read as zeros.
    /// Only logical blocks below `limit_block` (the data part of a directory) are read.
    fn content(&self, inode: &Inode, max: u64, limit_block: u64) -> Result<Vec<u8>> {
        if inode.format == 1 {
            return Ok(inode.fork.get(..(inode.size as usize).min(inode.fork.len())).ok_or(BAD)?.to_vec());
        }
        let size = inode.size.min(max);
        let mut out = alloc::vec![0u8; size as usize];
        for e in self.extent_list(inode)? {
            if e.unwritten || e.start >= limit_block {
                continue;
            }
            let start = e.start * self.block_size;
            if start >= size {
                continue;
            }
            let length = (e.count * self.block_size).min(size - start);
            let mut chunk = alloc::vec![0u8; length as usize];
            // an extent does not cross an allocation group
            self.read_at(self.block_offset(e.block)?, &mut chunk)?;
            out[start as usize..(start + length) as usize].copy_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Names and inode numbers in a directory.
    fn entries(&self, directory: &Inode) -> Result<Vec<(String, u64)>> {
        let mut out = Vec::new();
        if directory.format == 1 {
            let d = &directory.fork;
            let (count, wide) = (*d.first().ok_or(BAD)? as usize, *d.get(1).ok_or(BAD)? as usize);
            let width = if wide > 0 { 8 } else { 4 };
            let mut at = 2 + width; // the parent
            let count = if wide > 0 { wide } else { count };
            for _ in 0..count {
                let length = *d.get(at).ok_or(BAD)? as usize;
                at += 3; // length and offset
                let name = d.get(at..at + length).ok_or(BAD)?;
                at += length + self.ftype as usize;
                let number = if width == 8 { be64(d, at)? } else { be32(d, at)? as u64 };
                at += width;
                out.push((String::from_utf8_lossy(name).into_owned(), number));
            }
            return Ok(out);
        }
        // the data blocks lie below 32 GiB in the file; leaf and node blocks above
        let limit = (1u64 << 35) / self.block_size;
        let directory_size = {
            let mut max_end = 0;
            for e in self.extent_list(directory)? {
                if e.start < limit {
                    max_end = max_end.max((e.start + e.count) * self.block_size);
                }
            }
            max_end
        };
        if directory_size > MAX_DIR_BYTES {
            return Err("XFS directory too big");
        }
        let probe = Inode { mode: directory.mode, size: directory_size, format: directory.format, extents: directory.extents, fork: directory.fork.clone() };
        let data = self.content(&probe, MAX_DIR_BYTES, limit)?;
        let unit = (self.block_size << self.dir_blk_log) as usize;
        for block in data.chunks(unit) {
            let magic = be32(block, 0).unwrap_or(0);
            let (header, end) = match magic {
                0x58443242 => (16, None),            // XD2B: block directory (v4)
                0x58444233 => (64, None),            // XDB3 (v5)
                0x58443244 | 0x58444433 => (if magic == 0x58443244 { 16 } else { 64 }, Some(block.len())), // XD2D, XDD3: data block
                _ => continue,
            };
            let end = match end {
                Some(e) => e,
                None => {
                    let tail = block.len().checked_sub(8).ok_or(BAD)?;
                    let entries = be32(block, tail)? as usize;
                    tail.checked_sub(entries * 8).ok_or(BAD)?
                }
            };
            let mut at = header;
            while at + 8 <= end {
                if be16(block, at)? == 0xFFFF {
                    let length = be16(block, at + 2)? as usize;
                    if length < 8 || length % 8 != 0 {
                        return Err(BAD);
                    }
                    at += length;
                    continue;
                }
                let number = be64(block, at)?;
                let name_length = *block.get(at + 8).ok_or(BAD)? as usize;
                let name = block.get(at + 9..at + 9 + name_length).ok_or(BAD)?;
                out.push((String::from_utf8_lossy(name).into_owned(), number));
                at += (8 + 1 + name_length + self.ftype as usize + 2).next_multiple_of(8);
            }
        }
        out.retain(|(name, _)| name != "." && name != "..");
        Ok(out)
    }

    fn lookup(&self, path: &str) -> Result<Inode> {
        let mut inode = self.inode(self.root)?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if inode.mode & TYPE_MASK != TYPE_DIR {
                return Err("not a directory");
            }
            let number = self.entries(&inode)?.into_iter().find(|(name, _)| name == part).ok_or("not found")?.1;
            inode = self.inode(number)?;
        }
        Ok(inode)
    }

    fn link_target(&self, inode: &Inode) -> String {
        self.content(inode, 4096, u64::MAX).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()
    }
}

impl FileSystem for Xfs {
    fn name(&self) -> &'static str {
        "XFS"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if directory.mode & TYPE_MASK != TYPE_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, number) in self.entries(&directory)? {
            let inode = self.inode(number)?;
            let kind = match inode.mode & TYPE_MASK {
                TYPE_DIR => Kind::Directory,
                TYPE_LINK => Kind::Symlink(self.link_target(&inode)),
                _ => Kind::File,
            };
            out.push(DirEntry { name, kind, size: inode.size });
        }
        Ok(out)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let inode = self.lookup(path)?;
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {
                if inode.size > MAX_FILE {
                    return Err("file too big for DerpOS (64 MiB)");
                }
                self.content(&inode, MAX_FILE, u64::MAX)
            }
            TYPE_DIR => Err("is a directory"),
            TYPE_LINK => Err("is a symbolic link (not followed yet)"),
            _ => Err("not a regular file"),
        }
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
    if writable {
        return Err("XFS can only be read (mount without -w)");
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
    if !(512..=65536).contains(&block_size) || !block_size.is_power_of_two() || ag_blocks == 0 || ag_count == 0 || ag_count > 1 << 20
        || !(256..=2048).contains(&inode_size) || ag_blk_log > 32 || inop_blk_log > 16 || (1u64 << ag_blk_log) < ag_blocks
        || sb[0x78] as u64 != block_size.trailing_zeros() as u64
    {
        return Err("damaged XFS superblock");
    }
    if be64(&sb, 0x30)? == 0 {
        return Err("XFS with an external log is not supported");
    }
    let xfs = Xfs {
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
    Ok(Some(Box::new(xfs)))
}
