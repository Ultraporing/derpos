//! ext2/3/4; writing (ext4 only) is in `ext4/write.rs`. Offsets follow the kernel.org ext4 disk layout
//! documentation. Every on-disk value is untrusted.

mod write;

use crate::block::Result;
use crate::fs::Walk;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const MAX_DIR: u64 = 8 * 1024 * 1024;

// incompat features
const RECOVER: u32 = 0x4;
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
    blocks_per_group: u32,
    inodes_per_group: u32,
    inodes: u32,
    inode_size: usize,
    descriptor_size: usize,
    first_data_block: u64,
    first_meta_bg: u32,
    sparse_super: bool,
    incompat: u32,
}

struct Inode {
    mode: u16,
    flags: u32,
    size: u64,
    map: [u8; 60],
}

/// File content being assembled; `blocks_left` bounds the work on damaged trees.
struct Reader {
    data: Vec<u8>,
    blocks_left: u64,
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

    /// Copies `count` blocks starting at `physical` to file block `logical`.
    fn copy_run(&self, r: &mut Reader, logical: u64, physical: u64, count: u64) -> Result<()> {
        let bs = self.block_size;
        let size = r.data.len();
        let start = (logical as usize).saturating_mul(bs);
        if start >= size {
            return Ok(());
        }
        let end = size.min(start.saturating_add(count as usize * bs));
        let whole = (end - start) / bs * bs;
        let mut done = 0;
        while done < whole {
            let n = (whole - done).min(64 * 1024);
            self.read_blocks(physical + (done / bs) as u64, &mut r.data[start + done..start + done + n])?;
            done += n;
        }
        if start + whole < end {
            let last = self.block(physical + (whole / bs) as u64)?;
            r.data[start + whole..end].copy_from_slice(&last[..end - start - whole]);
        }
        Ok(())
    }

    fn walk_extents(&self, r: &mut Reader, node: &[u8], max_depth: u16) -> Result<()> {
        const BAD: &str = "damaged ext4 extent tree";
        if node.len() < 12 || rd16(node, 0) != 0xF30A {
            return Err(BAD);
        }
        let (entries, depth) = (rd16(node, 2) as usize, rd16(node, 6));
        if entries > (node.len() - 12) / 12 || depth > max_depth {
            return Err(BAD);
        }
        for e in node[12..12 + entries * 12].chunks(12) {
            r.blocks_left = r.blocks_left.checked_sub(1).ok_or(BAD)?;
            if depth == 0 {
                let length = rd16(e, 4);
                if length <= 32768 {
                    // longer means unwritten: reads as zeros
                    let start = (rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64;
                    self.copy_run(r, rd32(e, 0) as u64, start, length as u64)?;
                }
            } else {
                let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
                let child = self.block(child)?;
                self.walk_extents(r, &child, depth - 1)?;
            }
        }
        Ok(())
    }

    /// Legacy block map. Level 0 is a data block.
    fn walk_map(&self, r: &mut Reader, block: u32, level: u32, logical: &mut u64) -> Result<()> {
        let per = (self.block_size / 4) as u64;
        if logical.saturating_mul(self.block_size as u64) >= r.data.len() as u64 {
            return Ok(());
        }
        if block == 0 {
            *logical += per.pow(level);
            return Ok(());
        }
        if level == 0 {
            self.copy_run(r, *logical, block as u64, 1)?;
            *logical += 1;
            return Ok(());
        }
        r.blocks_left = r.blocks_left.checked_sub(1).ok_or("damaged ext4 block map")?;
        for entry in self.block(block as u64)?.chunks(4) {
            self.walk_map(r, rd32(entry, 0), level - 1, logical)?;
        }
        Ok(())
    }

    fn content(&self, inode: &Inode, limit: u64) -> Result<Vec<u8>> {
        if inode.flags & ENCRYPTED != 0 {
            return Err("encrypted file (fscrypt) not supported");
        }
        if inode.flags & INLINE_DATA != 0 {
            return Err("inline-data files not supported yet");
        }
        if inode.size > limit {
            return Err("file too large");
        }
        let mut r = Reader { data: alloc::vec![0; inode.size as usize], blocks_left: 100_000 };
        if inode.flags & EXTENTS != 0 {
            self.walk_extents(&mut r, &inode.map, 5)?;
        } else {
            let mut logical = 0;
            for i in 0..15 {
                let level = if i < 12 { 0 } else { i as u32 - 11 };
                self.walk_map(&mut r, rd32(&inode.map, i * 4), level, &mut logical)?;
            }
        }
        Ok(r.data)
    }

    /// Where file block `logical` lives: (physical block, or None for a hole or unwritten extent; how many blocks
    /// the answer holds). Only the tree blocks on the way are read.
    fn map_block(&self, inode: &Inode, logical: u64) -> Result<(Option<u64>, u64)> {
        const BAD: &str = "damaged ext4 extent tree";
        let mut node: Vec<u8> = inode.map.to_vec();
        let mut limit = u64::MAX; // first logical block the current node does not cover
        let mut expect: Option<u16> = None;
        loop {
            if node.len() < 12 || rd16(&node, 0) != 0xF30A {
                return Err(BAD);
            }
            let (entries, depth) = (rd16(&node, 2) as usize, rd16(&node, 6));
            if entries > (node.len() - 12) / 12 || depth > 5 || expect.is_some_and(|d| d != depth) {
                return Err(BAD);
            }
            let list = &node[12..12 + entries * 12];
            if depth == 0 {
                for e in list.chunks(12) {
                    let start = rd32(e, 0) as u64;
                    let raw = rd16(e, 4) as u64;
                    let (unwritten, length) = if raw > 32768 { (true, raw - 32768) } else { (false, raw) };
                    if logical < start {
                        return Ok((None, start.min(limit).saturating_sub(logical).max(1)));
                    }
                    if logical < start + length {
                        let off = logical - start;
                        let physical = ((rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64).saturating_add(off);
                        return Ok(((!unwritten).then_some(physical), length - off));
                    }
                }
                return Ok((None, limit.saturating_sub(logical).max(1)));
            }
            let pick = list.chunks(12).rposition(|e| rd32(e, 0) as u64 <= logical);
            let Some(i) = pick else {
                let first = list.chunks(12).next().map_or(limit, |e| rd32(e, 0) as u64);
                return Ok((None, first.min(limit).saturating_sub(logical).max(1)));
            };
            if let Some(next) = list.chunks(12).nth(i + 1) {
                limit = limit.min(rd32(next, 0) as u64);
            }
            let e = &list[i * 12..i * 12 + 12];
            let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
            node = self.block(child)?;
            expect = Some(depth - 1);
        }
    }

    /// Reads `dst.len()` bytes starting `skip` bytes into block `block`.
    fn read_mapped(&self, block: u64, skip: usize, dst: &mut [u8]) -> Result<()> {
        let bs = self.block_size;
        let mut done = 0;
        let mut at = block;
        if skip != 0 || dst.len() < bs {
            let data = self.block(at)?;
            let n = dst.len().min(bs - skip);
            dst[..n].copy_from_slice(&data[skip..skip + n]);
            done = n;
            at += 1;
        }
        let whole = (dst.len() - done) / bs * bs;
        let mut part = 0;
        while part < whole {
            let n = (whole - part).min(64 * 1024);
            self.read_blocks(at + (part / bs) as u64, &mut dst[done + part..done + part + n])?;
            part += n;
        }
        done += whole;
        at += (whole / bs) as u64;
        if done < dst.len() {
            let data = self.block(at)?;
            let n = dst.len() - done;
            dst[done..].copy_from_slice(&data[..n]);
        }
        Ok(())
    }

    /// Positional read of a regular file's content.
    fn read_range(&self, inode: &Inode, offset: u64, out: &mut [u8]) -> Result<usize> {
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            TYPE_LINK => return Err("is a symbolic link (not followed yet)"),
            _ => return Err("not a regular file"),
        }
        if inode.flags & ENCRYPTED != 0 {
            return Err("encrypted file (fscrypt) not supported");
        }
        if inode.flags & INLINE_DATA != 0 {
            return Err("inline-data files not supported yet");
        }
        if offset >= inode.size {
            return Ok(0);
        }
        let n = (out.len() as u64).min(inode.size - offset) as usize;
        let out = &mut out[..n];
        if inode.flags & EXTENTS == 0 {
            let all = self.content(inode, max_file())?;
            out.copy_from_slice(&all[offset as usize..offset as usize + n]);
            return Ok(n);
        }
        let bs = self.block_size as u64;
        let mut done = 0;
        while done < n {
            let pos = offset + done as u64;
            let within = (pos % bs) as usize;
            let (physical, run) = self.map_block(inode, pos / bs)?;
            let seg = (run.saturating_mul(bs) - within as u64).min((n - done) as u64) as usize;
            match physical {
                Some(p) => self.read_mapped(p, within, &mut out[done..done + seg])?,
                None => out[done..done + seg].fill(0),
            }
            done += seg;
        }
        Ok(n)
    }

    fn entry_of(&self, path: &str, inode: &Inode) -> DirEntry {
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        let kind = match inode.mode & TYPE_MASK {
            TYPE_DIR => Kind::Directory,
            TYPE_LINK => Kind::Symlink(self.link_target(inode)),
            _ => Kind::File,
        };
        DirEntry { name: String::from(name), kind, size: inode.size }
    }

    /// (inode number, name) of every live entry.
    fn entries(&self, directory: &Inode) -> Result<Vec<(u32, String)>> {
        let data = self.content(directory, MAX_DIR)?;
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
                out.push((inode, String::from_utf8_lossy(&data[at + 8..at + 8 + name_length]).into_owned()));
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
    fn name(&self) -> &'static str {
        "ext4"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if directory.mode & TYPE_MASK != TYPE_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (number, name) in self.entries(&directory)? {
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
        let inode = self.lookup(path)?;
        self.read_range(&inode, offset, out)
    }

    fn write_at(&mut self, _path: &str, _offset: u64, _data: &[u8]) -> Result<()> {
        Err("read-only filesystem")
    }

    fn set_len(&mut self, _path: &str, _len: u64) -> Result<()> {
        Err("read-only filesystem")
    }
}

/// Ok(None) means "this is not ext2/3/4".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 4 {
        return Ok(None);
    }
    let mut sb = [0u8; 1024];
    volume.read(2, &mut sb)?;
    if rd16(&sb, 0x38) != 0xEF53 {
        return Ok(None);
    }
    let (log_block, incompat) = (rd32(&sb, 0x18), rd32(&sb, 0x60));
    if incompat & !SUPPORTED != 0 {
        return Err("unsupported ext4 features");
    }
    if incompat & RECOVER != 0 {
        return Err("journal needs recovery: boot Linux once and shut it down cleanly");
    }
    if log_block > 6 {
        return Err("unsupported block size");
    }
    let block_size = 1024usize << log_block;
    let mut blocks = rd32(&sb, 4) as u64;
    if incompat & IS_64BIT != 0 {
        blocks |= (rd32(&sb, 0x150) as u64) << 32;
    }
    let ext = Ext4 {
        volume: volume.clone(),
        block_size,
        blocks: blocks.min(volume.sectors / (block_size / 512) as u64),
        blocks_per_group: rd32(&sb, 0x20),
        inodes_per_group: rd32(&sb, 0x28),
        inodes: rd32(&sb, 0),
        inode_size: if rd32(&sb, 0x4C) >= 1 { rd16(&sb, 0x58) as usize } else { 128 },
        descriptor_size: if incompat & IS_64BIT != 0 { rd16(&sb, 0xFE) as usize } else { 32 },
        first_data_block: rd32(&sb, 0x14) as u64,
        first_meta_bg: rd32(&sb, 0x104),
        sparse_super: rd32(&sb, 0x64) & 1 != 0,
        incompat,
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
    if ext.inode(2)?.mode & TYPE_MASK != TYPE_DIR {
        return Err("damaged ext4: no root directory");
    }
    if writable {
        return Ok(Some(write::mount(ext, sb)?));
    }
    Ok(Some(Box::new(ext)))
}
