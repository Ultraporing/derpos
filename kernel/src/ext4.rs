//! ext2/3/4; writing (ext4 only) is in `ext4/write`, the journal in `ext4/journal`. Offsets follow the kernel.org ext4 disk layout
//! documentation. Every on-disk value is untrusted.

mod hibernate;
mod journal;
mod read;
mod write;

use crate::block::Result;
use crate::fs::Walk;
use crate::fs::{DirEntry, FileSystem, Kind, Space};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}

// incompat features
const RECOVER: u32 = 0x4;
const METADATA_CSUM: u32 = 0x400; // ro_compat
const HAS_JOURNAL: u32 = 0x4; // compat
const META_BG: u32 = 0x10;
const IS_64BIT: u32 = 0x80;
const SUPPORTED: u32 =
    0x2 | 0x4 | 0x10 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x2000 | 0x4000 | 0x8000 | 0x10000 | 0x20000;

// inode flags
const ENCRYPTED: u32 = 0x800;
const EXTENTS: u32 = 0x80000;
const INLINE_DATA: u32 = 0x1000_0000;

const TYPE_MASK: u16 = 0xF000;
const TYPE_DIR: u16 = 0x4000;
const TYPE_FILE: u16 = 0x8000;
const TYPE_LINK: u16 = 0xA000;

fn rd16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

struct Ext4 {
    volume: Volume,
    block_size: usize,
    blocks: u64,
    free: u64, // as the superblock said at the mount
    blocks_per_group: u32,
    inodes_per_group: u32,
    inodes: u32,
    inode_size: usize,
    descriptor_size: usize,
    first_data_block: u64,
    first_meta_bg: u32,
    sparse_super: bool,
    incompat: u32,
    /// The file read last: a file read in pieces is looked up once. Cleared by every change.
    last: Option<(String, Inode, u64)>, // with `Volume::writes` at the lookup
}

struct Inode {
    mode: u16,
    flags: u32,
    size: u64,
    map: [u8; 60],
}

impl Ext4 {
    fn read_blocks(&self, block: u64, out: &mut [u8]) -> Result<()> {
        let count = (out.len() / self.block_size) as u64;
        if block >= self.blocks || count > self.blocks - block {
            return Err("damaged ext4: block out of range");
        }
        self.volume.read(block * (self.block_size / 512) as u64, out)
    }

    fn block(&self, number: u64) -> Result<Vec<u8>> {
        let mut data = alloc::vec![0; self.block_size];
        self.read_blocks(number, &mut data)?;
        Ok(data)
    }

    fn group_has_super(&self, group: u32) -> bool {
        let power_of = |base: u32| {
            let mut n = group;
            while n > 1 && n % base == 0 {
                n /= base;
            }
            n == 1
        };
        !self.sparse_super || group <= 1 || power_of(3) || power_of(5) || power_of(7)
    }

    fn inode(&self, number: u32) -> Result<Inode> {
        if number < 1 || number > self.inodes {
            return Err("damaged ext4: bad inode number");
        }
        let (group, index) = ((number - 1) / self.inodes_per_group, (number - 1) % self.inodes_per_group);
        let per_block = (self.block_size / self.descriptor_size) as u32;
        let descriptor_block = if self.incompat & META_BG != 0 && group / per_block >= self.first_meta_bg {
            let first = group / per_block * per_block;
            self.first_data_block + first as u64 * self.blocks_per_group as u64 + self.group_has_super(first) as u64
        } else {
            // After the superblock's block (1 for 1 KiB blocks, also when bigalloc says first_data_block 0).
            self.first_data_block.max((self.block_size == 1024) as u64) + 1 + (group / per_block) as u64
        };
        let data = self.block(descriptor_block)?;
        let d = &data[(group % per_block) as usize * self.descriptor_size..][..self.descriptor_size];
        let mut table = rd32(d, 8) as u64;
        if self.descriptor_size >= 64 {
            table |= (rd32(d, 0x28) as u64) << 32;
        }
        let offset = index as u64 * self.inode_size as u64;
        let data = self.block(table.saturating_add(offset / self.block_size as u64))?;
        let raw = &data[(offset % self.block_size as u64) as usize..][..128];
        Ok(Inode {
            mode: rd16(raw, 0),
            flags: rd32(raw, 0x20),
            size: rd32(raw, 4) as u64 | (rd32(raw, 0x6C) as u64) << 32,
            map: raw[0x28..0x28 + 60].try_into().unwrap(),
        })
    }

    fn entry_of(&self, path: &str, inode: &Inode) -> DirEntry {
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        DirEntry { name: String::from(name), kind: self.kind(inode), size: inode.size }
    }

    /// What `list` and `stat` report for an inode; a symbolic link carries its target.
    fn kind(&self, inode: &Inode) -> Kind {
        match inode.mode & TYPE_MASK {
            TYPE_DIR => Kind::Directory,
            TYPE_LINK => Kind::Symlink(self.link_target(inode)),
            _ => Kind::File,
        }
    }

    /// (inode number, name) of every live entry.
    fn entries(&self, directory: &Inode) -> Result<Vec<(u32, String)>> {
        let data = self.content(directory, crate::mem::file_limit())?;
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= data.len() {
            let length = rd16(&data, at + 4) as usize;
            let name_length = data[at + 6] as usize;
            if length < 8 || at + length > data.len() || 8 + name_length > length {
                break;
            }
            let inode = rd32(&data, at);
            if inode != 0 && name_length != 0 {
                crate::fs::push_entry(&mut out, (inode, crate::fs::entry_name(&data[at + 8..at + 8 + name_length])?))?;
            }
            at += length;
        }
        Ok(out)
    }

    fn lookup(&self, path: &str) -> Result<Inode> {
        let mut inode = self.inode(2)?;
        let mut walk = Walk::new(2);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if inode.mode & TYPE_MASK != TYPE_DIR {
                return Err("not a directory");
            }
            let (number, _) = self.entries(&inode)?.into_iter().find(|e| e.1 == part).ok_or("not found")?;
            walk.enter(number as u64)?;
            inode = self.inode(number)?;
        }
        Ok(inode)
    }

    fn link_target(&self, inode: &Inode) -> String {
        let bytes = if inode.size < 60 && inode.flags & (EXTENTS | INLINE_DATA) == 0 {
            inode.map[..inode.size as usize].to_vec()
        } else {
            self.content(inode, 4096).unwrap_or_default()
        };
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl FileSystem for Ext4 {
    fn case_sensitive(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "ext4"
    }

    fn space(&mut self) -> Option<Space> {
        Some(Space { block: self.block_size as u64, total: self.blocks, free: self.free.min(self.blocks) })
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if directory.mode & TYPE_MASK != TYPE_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (number, name) in self.entries(&directory)? {
            let inode = self.inode(number)?;
            crate::fs::push_entry(&mut out, DirEntry { name, kind: self.kind(&inode), size: inode.size })?;
        }
        Ok(out)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let inode = self.lookup(path)?;
        match inode.mode & TYPE_MASK {
            TYPE_FILE => self.content(&inode, max_file()),
            TYPE_DIR => Err("is a directory"),
            TYPE_LINK => Err("is a symbolic link (not followed yet)"),
            _ => Err("not a regular file"),
        }
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let inode = self.lookup(path)?;
        Ok(self.entry_of(path, &inode))
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        // a failed lookup keeps the old entry: a read through a link fails before it is followed
        let writes = self.volume.writes();
        if self.last.as_ref().is_none_or(|last| last.0 != path || last.2 != writes) {
            let inode = self.lookup(path)?;
            if inode.mode & TYPE_MASK != TYPE_FILE {
                return self.read_range(&inode, offset, out); // the error for it; only files are remembered
            }
            self.last = Some((String::from(path), inode, writes));
        }
        let Some((_, inode, _)) = &self.last else { return Err("not found") };
        self.read_range(inode, offset, out)
    }

    fn write_at(&mut self, _path: &str, _offset: u64, _data: &[u8]) -> Result<()> {
        Err("read-only filesystem")
    }

    fn set_len(&mut self, _path: &str, _len: u64) -> Result<()> {
        Err("read-only filesystem")
    }
}

/// Ok(None) means "this is not ext2/3/4". A writable mount of a volume that needs recovery replays its journal.
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    open(volume, writable, true)
}

fn open(volume: &Volume, writable: bool, replay: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 4 {
        return Ok(None);
    }
    let mut sb = [0u8; 1024];
    volume.read(2, &mut sb)?;
    if rd16(&sb, 0x38) != 0xEF53 {
        return Ok(None);
    }
    let incompat = rd32(&sb, 0x60);
    if incompat & !SUPPORTED != 0 {
        return Err("unsupported ext4 features");
    }
    if incompat & RECOVER != 0 && !writable {
        return Err("journal needs recovery: mount read-write (-w) to replay it, or boot Linux");
    }
    let ext = parse(volume, &sb)?;
    if writable && replay && hibernate::found() {
        return Err("a hibernated Linux is on this computer: resume it and shut it down before anything is written");
    }
    if incompat & RECOVER != 0 {
        // the replay trusts what the superblock says: it must be the one that was written
        if rd32(&sb, 0x64) & METADATA_CSUM != 0 && rd32(&sb, 0x3FC) != crate::crc32c::update(!0, &sb[..0x3FC]) {
            return Err("ext4 superblock checksum mismatch: run e2fsck");
        }
        let journal = if rd32(&sb, 0x5C) & HAS_JOURNAL != 0 { rd32(&sb, 0xE0) } else { 0 };
        if !replay || journal == 0 {
            return Err("journal needs recovery: boot Linux once and shut it down cleanly");
        }
        let blocks = journal::replay(&ext, journal)?;
        crate::println!("ext4: journal replayed ({blocks} blocks)");
        // The replay may have changed anything: read the volume again.
        return open(volume, writable, false);
    }
    if ext.inode(2)?.mode & TYPE_MASK != TYPE_DIR {
        return Err("damaged ext4: no root directory");
    }
    if writable {
        return Ok(Some(write::mount(ext, sb)?));
    }
    Ok(Some(Box::new(ext)))
}

/// Does a writable mount of this volume replay a journal?
pub fn needs_recovery(volume: &Volume) -> bool {
    let mut sb = [0u8; 1024];
    volume.sectors >= 4
        && volume.read(2, &mut sb).is_ok()
        && rd16(&sb, 0x38) == 0xEF53
        && rd32(&sb, 0x60) & RECOVER != 0
}

/// The volume as the superblock `sb` describes it; the journal is not looked at.
fn parse(volume: &Volume, sb: &[u8; 1024]) -> Result<Ext4> {
    let (log_block, incompat) = (rd32(sb, 0x18), rd32(sb, 0x60));
    if incompat & !SUPPORTED != 0 {
        return Err("unsupported ext4 features");
    }
    if log_block > 6 {
        return Err("unsupported block size");
    }
    let block_size = 1024usize << log_block;
    let mut blocks = rd32(sb, 4) as u64;
    if incompat & IS_64BIT != 0 {
        blocks |= (rd32(sb, 0x150) as u64) << 32;
    }
    let ext = Ext4 {
        volume: volume.clone(),
        block_size,
        blocks: blocks.min(volume.sectors / (block_size / 512) as u64),
        free: rd32(sb, 0x0C) as u64 | if incompat & IS_64BIT != 0 { (rd32(sb, 0x158) as u64) << 32 } else { 0 },
        blocks_per_group: rd32(sb, 0x20),
        inodes_per_group: rd32(sb, 0x28),
        inodes: rd32(sb, 0),
        inode_size: if rd32(sb, 0x4C) >= 1 { rd16(sb, 0x58) as usize } else { 128 },
        descriptor_size: if incompat & IS_64BIT != 0 { rd16(sb, 0xFE) as usize } else { 32 },
        first_data_block: rd32(sb, 0x14) as u64,
        first_meta_bg: rd32(sb, 0x104),
        sparse_super: rd32(sb, 0x64) & 1 != 0,
        incompat,
        last: None,
    };
    if ext.blocks_per_group == 0
        || ext.inodes_per_group == 0
        || !ext.inode_size.is_power_of_two()
        || ext.inode_size < 128
        || ext.inode_size > block_size
        || !ext.descriptor_size.is_power_of_two()
        || !(32..=64).contains(&ext.descriptor_size)
    {
        return Err("damaged ext4 superblock");
    }
    Ok(ext)
}
