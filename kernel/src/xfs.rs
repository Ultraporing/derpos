//! XFS (versions 4 and 5), read, and write of existing files that fit in the blocks they already have. Offsets follow the kernel.org XFS
//! documentation: all values are big endian. Files and directories in the
//! formats mkfs.xfs makes (local, extent list, B+tree fork; short form, block,
//! leaf and node directories). Checksums are not verified. A dirty log is not
//! replayed: mount only volumes that were unmounted cleanly. Every value read
//! from the disk is untrusted.

pub mod log;

use crate::block::Result;
use crate::fs::Walk;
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
            self.read_raw(self.block_offset(e.block)?, &mut chunk)?;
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
        let probe = Inode {
            number: directory.number,
            mode: directory.mode,
            size: directory_size,
            format: directory.format,
            extents: directory.extents,
            fork: directory.fork.clone(),
        };
        let data = self.content(&probe, MAX_DIR_BYTES, limit)?;
        let unit = (self.block_size << self.dir_blk_log) as usize;
        for block in data.chunks(unit) {
            let magic = be32(block, 0).unwrap_or(0);
            let (header, end) = match magic {
                0x58443242 => (16, None), // XD2B: block directory (v4)
                0x58444233 => (64, None), // XDB3 (v5)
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

    /// Replaces the content of an existing file. The new content has to fit in the blocks the file has (no
    /// allocation yet): a file can be overwritten, and shortened or lengthened up to its last block.
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        if !self.writable {
            return Err("read-only filesystem");
        }
        let inode = self
            .lookup(path)
            .map_err(|e| if e == "not found" { "XFS: creating files is not supported yet" } else { e })?;
        if inode.mode & TYPE_MASK != TYPE_FILE {
            return Err("not a regular file");
        }
        if data.len() as u64 > MAX_FILE {
            return Err("file too big for DerpOS (64 MiB)");
        }
        let needed = (data.len() as u64).div_ceil(self.block_size);
        let mut plan: Vec<(u64, u64)> = Vec::new();
        let mut next = 0;
        for e in self.extent_list(&inode)? {
            if next >= needed {
                break;
            }
            if e.start > next {
                return Err("XFS: the file has holes; not supported for writing");
            }
            if e.start < next || e.unwritten {
                return Err("XFS: unwritten or overlapping extents are not supported for writing");
            }
            let take = e.count.min(needed - next);
            plan.push((e.block, take));
            next += take;
        }
        if next < needed {
            return Err("XFS: the new content does not fit in the blocks of the file (growing is not supported yet)");
        }
        if self.shared(&plan)? {
            return Err("XFS: the file shares blocks with another (reflink); not supported for writing");
        }
        let mut at = 0usize;
        for (block, count) in plan {
            let length = (count * self.block_size) as usize;
            let mut buffer = alloc::vec![0u8; length];
            let n = length.min(data.len() - at);
            buffer[..n].copy_from_slice(&data[at..at + n]);
            self.write_raw(self.block_offset(block)?, &buffer)?;
            at += n;
        }
        self.set_size(inode.number, data.len() as u64)
    }

    fn ranges(&self) -> bool {
        true // for reading; writing falls back to the whole file
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let inode = self.lookup(path)?;
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        let kind = match inode.mode & TYPE_MASK {
            TYPE_DIR => Kind::Directory,
            TYPE_LINK => Kind::Symlink(self.link_target(&inode)),
            _ => Kind::File,
        };
        Ok(DirEntry { name: String::from(name), kind, size: inode.size })
    }

    /// Reads only the blocks of the extents that overlap the range; holes and unwritten extents read as zeros.
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let inode = self.lookup(path)?;
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            TYPE_LINK => return Err("is a symbolic link (not followed yet)"),
            _ => return Err("not a regular file"),
        }
        let n = (out.len() as u64).min(inode.size.saturating_sub(offset)) as usize;
        if n == 0 {
            return Ok(0);
        }
        let out = &mut out[..n];
        if inode.format == 1 {
            let data = inode.fork.get(..(inode.size as usize).min(inode.fork.len())).ok_or(BAD)?;
            out.fill(0);
            let start = (offset as usize).min(data.len());
            let m = n.min(data.len() - start);
            out[..m].copy_from_slice(&data[start..start + m]);
            return Ok(n);
        }
        out.fill(0);
        let end = offset + n as u64;
        for e in self.extent_list(&inode)? {
            let (from, to) = (e.start * self.block_size, (e.start + e.count) * self.block_size);
            if e.unwritten || to <= offset || from >= end {
                continue;
            }
            let (s, t) = (from.max(offset), to.min(end));
            // an extent does not cross an allocation group
            let physical = self.block_offset(e.block)? + (s - from);
            self.read_raw(physical, &mut out[(s - offset) as usize..(t - offset) as usize])?;
        }
        Ok(n)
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
