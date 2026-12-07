//! ext4 write support: `write_file`, `mkdir`, `remove`.
//!
//! The journal is not used. A writable mount therefore requires a clean
//! filesystem with an empty journal, and every operation runs like this:
//!
//! 1. The whole change is planned in memory (`Tx`). Any error, including a
//!    full disk, drops the plan: nothing has been written.
//! 2. New file content goes to blocks that are still free on disk.
//! 3. The superblock loses its "cleanly unmounted" flag, then the metadata is
//!    written, then the flag comes back.
//!
//! So between operations the disk is consistent. A crash during step 3 leaves
//! the flag clear and e2fsck checks the filesystem at the next boot. After a
//! failed write the mount refuses further changes.
//!
//! Blocks that nothing refers to yet (new directory and extent tree blocks) are
//! written together with the file content in step 2.
//!
//! Every structure's checksum is verified before it is modified. Features that
//! are not fully maintained make the writable mount (or the operation) fail.

mod htree;

use super::{Ext4, TYPE_DIR, TYPE_FILE, TYPE_LINK, TYPE_MASK, rd16, rd32};
use crate::block::Result;
use crate::crc32c;
use crate::fs::{DirEntry, FileSystem};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

// compat
const HAS_JOURNAL: u32 = 0x4;
const RESIZE_INODE: u32 = 0x10;
const SPARSE_SUPER2: u32 = 0x200;
/// dir_prealloc, has_journal, ext_attr, resize_inode, dir_index,
/// sparse_super2, stable_inodes, orphan_file (only while empty, see ro_compat).
const COMPAT_OK: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x200 | 0x800 | 0x1000;
// incompat
const FILETYPE: u32 = 0x2;
const EXTENTS_FEATURE: u32 = 0x40;
const CSUM_SEED: u32 = 0x2000;
/// filetype, extents, 64bit, flex_bg, metadata_csum_seed.
const INCOMPAT_OK: u32 = FILETYPE | EXTENTS_FEATURE | 0x80 | 0x200 | CSUM_SEED;
// ro_compat
const GDT_CSUM: u32 = 0x10;
const DIR_NLINK: u32 = 0x20;
const METADATA_CSUM: u32 = 0x400;
/// sparse_super, large_file, huge_file, gdt_csum, dir_nlink, extra_isize,
/// metadata_csum.
const RO_COMPAT_OK: u32 = 0x1 | 0x2 | 0x8 | GDT_CSUM | DIR_NLINK | 0x40 | METADATA_CSUM;

// group descriptor flags
const INODE_UNINIT: u16 = 1;
const BLOCK_UNINIT: u16 = 2;
const INODE_ZEROED: u16 = 4;

// inode flags
const IMMUTABLE: u32 = 0x10;
const APPEND: u32 = 0x20;
const INDEX: u32 = 0x1000;
const HUGE_FILE: u32 = 0x40000;
const EXTENTS: u32 = 0x80000;
/// compressed, encrypted, immutable, append-only, verity, EA inode, inline
/// data, casefold: inodes we never change.
const FROZEN: u32 = 0x4 | 0x800 | IMMUTABLE | APPEND | 0x10_0000 | 0x20_0000 | 0x1000_0000 | 0x4000_0000;

const MAX_WRITE: usize = 32 * 1024 * 1024;
const MAX_DIR_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LINKS: u16 = 64999;
const ROOT: u32 = 2;
const DAMAGED: &str = "damaged ext4: refusing to write";
const CHECKSUM: &str = "ext4 checksum mismatch: refusing to write (run e2fsck)";
const FULL: &str = "disk full";

fn wr16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// A 32-bit value split into two 16-bit halves.
fn split16(b: &[u8], lo: usize, hi: Option<usize>) -> u32 {
    rd16(b, lo) as u32 | hi.map_or(0, |h| (rd16(b, h) as u32) << 16)
}

fn set_split16(b: &mut [u8], lo: usize, hi: Option<usize>, v: u32) {
    wr16(b, lo, v as u16);
    if let Some(h) = hi {
        wr16(b, h, (v >> 16) as u16);
    }
}

fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xA001 } else { crc >> 1 };
        }
    }
    crc
}

fn bit(map: &[u8], i: usize) -> bool {
    map[i / 8] & (1 << (i % 8)) != 0
}

fn set_bit(map: &mut [u8], i: usize, on: bool) {
    if on {
        map[i / 8] |= 1 << (i % 8);
    } else {
        map[i / 8] &= !(1 << (i % 8));
    }
}

/// A run of file blocks.
#[derive(Clone, Copy)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    unwritten: bool,
}

/// One directory record.
#[derive(Clone, Copy)]
struct Record {
    at: usize,
    length: usize,
    inode: u32,
    name_length: usize,
}

fn record_size(name_length: usize) -> usize {
    (8 + name_length + 3) & !3
}

fn put_record(block: &mut [u8], at: usize, length: usize, inode: u32, name: &[u8], kind: u8) {
    wr32(block, at, inode);
    wr16(block, at + 4, length as u16);
    block[at + 6] = name.len() as u8;
    block[at + 7] = kind;
    block[at + 8..at + 8 + name.len()].copy_from_slice(name);
}

/// An inode record (all `inode_size` bytes of it).
struct Node {
    number: u32,
    raw: Vec<u8>,
}

impl Node {
    fn mode(&self) -> u16 {
        rd16(&self.raw, 0)
    }
    fn kind(&self) -> u16 {
        self.mode() & TYPE_MASK
    }
    fn size(&self) -> u64 {
        rd32(&self.raw, 4) as u64 | (rd32(&self.raw, 0x6C) as u64) << 32
    }
    fn set_size(&mut self, size: u64) {
        wr32(&mut self.raw, 4, size as u32);
        wr32(&mut self.raw, 0x6C, (size >> 32) as u32);
    }
    fn links(&self) -> u16 {
        rd16(&self.raw, 0x1A)
    }
    fn set_links(&mut self, links: u16) {
        wr16(&mut self.raw, 0x1A, links);
    }
    fn flags(&self) -> u32 {
        rd32(&self.raw, 0x20)
    }
    fn set_flags(&mut self, flags: u32) {
        wr32(&mut self.raw, 0x20, flags);
    }
    fn generation(&self) -> u32 {
        rd32(&self.raw, 0x64)
    }
    fn xattr_block(&self) -> u64 {
        rd32(&self.raw, 0x68) as u64 | (rd16(&self.raw, 0x76) as u64) << 32
    }
    /// Sets i_blocks from a count of filesystem blocks.
    fn set_blocks(&mut self, blocks: u64, block_size: usize) {
        let sectors = blocks * (block_size / 512) as u64;
        let flags = self.flags() & !HUGE_FILE;
        self.set_flags(flags);
        wr32(&mut self.raw, 0x1C, sectors as u32);
        wr16(&mut self.raw, 0x74, (sectors >> 32) as u16);
    }
    /// ctime and mtime.
    fn touch(&mut self, time: u32, modified: bool) {
        wr32(&mut self.raw, 0x0C, time);
        if modified {
            wr32(&mut self.raw, 0x10, time);
        }
        let extra = if self.raw.len() > 128 { rd16(&self.raw, 0x80) as usize } else { 0 };
        if extra >= 8 && 0x88 <= self.raw.len() {
            wr32(&mut self.raw, 0x84, 0);
        }
        if modified && extra >= 12 && 0x8C <= self.raw.len() {
            wr32(&mut self.raw, 0x88, 0);
        }
    }
}

/// A planned change. Nothing reaches the disk before `commit`.
struct Tx<'a> {
    /// New contents of metadata blocks.
    blocks: BTreeMap<u64, Vec<u8>>,
    /// Directory blocks among them, to order the writes.
    directories: BTreeSet<u64>,
    /// Newly allocated blocks among them, written before anything refers to them.
    fresh: BTreeSet<u64>,
    /// Blocks written last, one by one in this order (htree splits).
    ordered: Vec<u64>,
    /// File content for newly allocated blocks: (first block, bytes).
    data: Vec<(u64, &'a [u8])>,
    /// Single blocks rewritten whole (partly new content), at most two per positional write.
    owned: Vec<(u64, Vec<u8>)>,
    free_blocks: u64,
    free_inodes: u32,
    /// Removal writes the directory first, creation writes it last.
    unlink: bool,
}

struct Writer {
    ext: Ext4,
    superblock: [u8; 1024],
    compat: u32,
    ro_compat: u32,
    seed: u32,
    groups: u32,
    first_inode: u32,
    /// Sorted, disjoint (start, end) of blocks that are never file blocks.
    reserved_areas: Vec<(u64, u64)>,
    time: u32,
    failed: bool,
}

impl Writer {
    fn metadata_csum(&self) -> bool {
        self.ro_compat & METADATA_CSUM != 0
    }

    fn group_csum(&self) -> bool {
        self.ro_compat & (METADATA_CSUM | GDT_CSUM) != 0
    }

    fn bs(&self) -> usize {
        self.ext.block_size
    }

    fn wide(&self) -> bool {
        self.ext.descriptor_size >= 64
    }

    fn new_tx<'a>(&self) -> Tx<'a> {
        let free = rd32(&self.superblock, 0x0C) as u64
            | if self.ext.incompat & super::IS_64BIT != 0 { (rd32(&self.superblock, 0x158) as u64) << 32 } else { 0 };
        Tx {
            blocks: BTreeMap::new(),
            directories: BTreeSet::new(),
            fresh: BTreeSet::new(),
            ordered: Vec::new(),
            data: Vec::new(),
            owned: Vec::new(),
            free_blocks: free,
            free_inodes: rd32(&self.superblock, 0x10),
            unlink: false,
        }
    }

    /// The planned (or current) content of a block.
    fn get<'t>(&self, tx: &'t mut Tx, number: u64) -> Result<&'t mut Vec<u8>> {
        if !tx.blocks.contains_key(&number) {
            let data = self.ext.block(number)?;
            tx.blocks.insert(number, data);
        }
        tx.blocks.get_mut(&number).ok_or(DAMAGED)
    }

    /// Like `get`, without keeping an unchanged copy in the plan.
    fn peek(&self, tx: &Tx, number: u64) -> Result<Vec<u8>> {
        match tx.blocks.get(&number) {
            Some(data) => Ok(data.clone()),
            None => self.ext.block(number),
        }
    }

    // ---- group descriptors ----

    fn descriptor_place(&self, group: u32) -> (u64, usize) {
        let per = (self.bs() / self.ext.descriptor_size) as u32;
        (self.ext.first_data_block + 1 + (group / per) as u64, (group % per) as usize * self.ext.descriptor_size)
    }

    fn descriptor_checksum(&self, group: u32, d: &[u8]) -> u16 {
        if self.metadata_csum() {
            let mut c = crc32c::update(self.seed, &group.to_le_bytes());
            c = crc32c::update(c, &d[..0x1E]);
            c = crc32c::update(c, &[0, 0]);
            c = crc32c::update(c, &d[0x20..]);
            c as u16
        } else {
            let mut c = crc16(!0, &self.superblock[0x68..0x78]);
            c = crc16(c, &group.to_le_bytes());
            c = crc16(c, &d[..0x1E]);
            crc16(c, &d[0x20..])
        }
    }

    fn descriptor(&self, tx: &Tx, group: u32) -> Result<Vec<u8>> {
        if group >= self.groups {
            return Err(DAMAGED);
        }
        let (block, at) = self.descriptor_place(group);
        let size = self.ext.descriptor_size;
        let d = match tx.blocks.get(&block) {
            Some(data) => data[at..at + size].to_vec(),
            None => self.ext.block(block)?[at..at + size].to_vec(),
        };
        if self.group_csum() && rd16(&d, 0x1E) != self.descriptor_checksum(group, &d) {
            return Err(CHECKSUM);
        }
        Ok(d)
    }

    fn set_descriptor(&self, tx: &mut Tx, group: u32, mut d: Vec<u8>) -> Result<()> {
        if self.group_csum() {
            let sum = self.descriptor_checksum(group, &d);
            wr16(&mut d, 0x1E, sum);
        }
        let (block, at) = self.descriptor_place(group);
        self.get(tx, block)?[at..at + d.len()].copy_from_slice(&d);
        Ok(())
    }

    /// Block bitmap, inode bitmap, inode table.
    fn locations(&self, d: &[u8]) -> [u64; 3] {
        [0usize, 4, 8].map(|at| rd32(d, at) as u64 | if self.wide() { (rd32(d, 0x20 + at) as u64) << 32 } else { 0 })
    }

    fn free_blocks_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x0C, self.wide().then_some(0x2C))
    }
    fn free_inodes_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x0E, self.wide().then_some(0x2E))
    }
    fn directories_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x10, self.wide().then_some(0x30))
    }
    fn unused_inodes_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x1C, self.wide().then_some(0x32))
    }
    fn flags_of(&self, d: &[u8]) -> u16 {
        if self.group_csum() { rd16(d, 0x12) } else { 0 }
    }

    fn bitmap_checksum_ok(&self, d: &[u8], map: &[u8], bits: u32, lo: usize, hi: usize) -> bool {
        if !self.metadata_csum() {
            return true;
        }
        let sum = crc32c::update(self.seed, &map[..bits as usize / 8]);
        let wide = self.ext.descriptor_size >= hi + 2;
        let mask = if wide { !0 } else { 0xFFFF };
        split16(d, lo, wide.then_some(hi)) == sum & mask
    }

    fn set_bitmap_checksum(&self, d: &mut [u8], map: &[u8], bits: u32, lo: usize, hi: usize) {
        if self.metadata_csum() {
            let sum = crc32c::update(self.seed, &map[..bits as usize / 8]);
            let wide = self.ext.descriptor_size >= hi + 2;
            set_split16(d, lo, wide.then_some(hi), sum);
        }
    }

    // ---- blocks ----

    fn is_reserved(&self, block: u64) -> bool {
        let i = self.reserved_areas.partition_point(|a| a.0 <= block);
        i > 0 && block < self.reserved_areas[i - 1].1
    }

    fn group_start(&self, group: u32) -> u64 {
        self.ext.first_data_block + group as u64 * self.ext.blocks_per_group as u64
    }

    fn blocks_in_group(&self, group: u32) -> usize {
        (self.ext.blocks - self.group_start(group)).min(self.ext.blocks_per_group as u64) as usize
    }

    /// The block bitmap of a group, verified; for a group that was never
    /// initialized it is computed from the layout.
    fn block_bitmap(&self, tx: &Tx, group: u32, d: &[u8]) -> Result<Vec<u8>> {
        let [at, _, _] = self.locations(d);
        let count = self.blocks_in_group(group);
        let map = if self.flags_of(d) & BLOCK_UNINIT != 0 {
            let mut map = alloc::vec![0u8; self.bs()];
            let start = self.group_start(group);
            let end = start + count as u64;
            let first = self.reserved_areas.partition_point(|a| a.1 <= start);
            for &(from, to) in &self.reserved_areas[first..] {
                if from >= end {
                    break;
                }
                for b in from.max(start)..to.min(end) {
                    set_bit(&mut map, (b - start) as usize, true);
                }
            }
            for i in count..self.bs() * 8 {
                set_bit(&mut map, i, true);
            }
            map
        } else {
            let map = self.peek(tx, at)?;
            if !self.bitmap_checksum_ok(d, &map, self.ext.blocks_per_group, 0x18, 0x38) {
                return Err(CHECKSUM);
            }
            map
        };
        // The count in the descriptor must agree, also for computed bitmaps.
        if (0..count).filter(|&i| !bit(&map, i)).count() != self.free_blocks_of(d) as usize {
            return Err("damaged ext4: block bitmap and free count disagree");
        }
        Ok(map)
    }

    fn store_block_bitmap(&self, tx: &mut Tx, group: u32, mut d: Vec<u8>, map: Vec<u8>, free: u32) -> Result<()> {
        let [at, _, _] = self.locations(&d);
        set_split16(&mut d, 0x0C, self.wide().then_some(0x2C), free);
        if self.group_csum() {
            let flags = self.flags_of(&d) & !BLOCK_UNINIT;
            wr16(&mut d, 0x12, flags);
        }
        self.set_bitmap_checksum(&mut d, &map, self.ext.blocks_per_group, 0x18, 0x38);
        tx.blocks.insert(at, map);
        self.set_descriptor(tx, group, d)
    }

    /// Allocates `count` blocks, as (start, length) runs.
    fn allocate(&self, tx: &mut Tx, count: u64, goal: u32) -> Result<Vec<(u64, u64)>> {
        let reserved = rd32(&self.superblock, 0x08) as u64
            | if self.ext.incompat & super::IS_64BIT != 0 { (rd32(&self.superblock, 0x154) as u64) << 32 } else { 0 };
        if count > tx.free_blocks.saturating_sub(reserved) {
            return Err(FULL);
        }
        let mut runs: Vec<(u64, u64)> = Vec::new();
        let mut left = count;
        for i in 0..self.groups {
            if left == 0 {
                break;
            }
            let group = ((goal as u64 + i as u64) % self.groups as u64) as u32;
            let d = self.descriptor(tx, group)?;
            let mut free = self.free_blocks_of(&d);
            if free == 0 {
                continue;
            }
            let mut map = self.block_bitmap(tx, group, &d)?;
            let start = self.group_start(group);
            for index in 0..self.blocks_in_group(group) {
                if left == 0 {
                    break;
                }
                if bit(&map, index) {
                    continue;
                }
                let block = start + index as u64;
                if self.is_reserved(block) || tx.blocks.contains_key(&block) {
                    return Err("damaged ext4: metadata block marked free");
                }
                set_bit(&mut map, index, true);
                match runs.last_mut() {
                    Some(r) if r.0 + r.1 == block && r.1 < 32768 => r.1 += 1,
                    _ => runs.push((block, 1)),
                }
                left -= 1;
                free = free.checked_sub(1).ok_or(DAMAGED)?;
                tx.free_blocks = tx.free_blocks.checked_sub(1).ok_or(DAMAGED)?;
                if runs.len() > 4096 {
                    return Err("free space too fragmented");
                }
            }
            self.store_block_bitmap(tx, group, d, map, free)?;
        }
        if left != 0 {
            return Err(FULL);
        }
        Ok(runs)
    }

    fn release(&self, tx: &mut Tx, start: u64, length: u64) -> Result<()> {
        let end = start.checked_add(length).ok_or(DAMAGED)?;
        if start < self.ext.first_data_block || end > self.ext.blocks {
            return Err(DAMAGED);
        }
        let mut block = start;
        while block < end {
            let group = ((block - self.ext.first_data_block) / self.ext.blocks_per_group as u64) as u32;
            let d = self.descriptor(tx, group)?;
            if self.flags_of(&d) & BLOCK_UNINIT != 0 {
                return Err(DAMAGED);
            }
            let mut map = self.block_bitmap(tx, group, &d)?;
            let mut free = self.free_blocks_of(&d);
            let first = self.group_start(group);
            let stop = end.min(first + self.blocks_in_group(group) as u64);
            while block < stop {
                let index = (block - first) as usize;
                if self.is_reserved(block) || !bit(&map, index) {
                    return Err("damaged ext4: file uses a free or metadata block");
                }
                set_bit(&mut map, index, false);
                free += 1;
                tx.free_blocks = tx.free_blocks.saturating_add(1);
                block += 1;
            }
            self.store_block_bitmap(tx, group, d, map, free)?;
        }
        Ok(())
    }

    // ---- inodes ----

    fn inode_place(&self, tx: &Tx, number: u32) -> Result<(u64, usize)> {
        if number < 1 || number > self.ext.inodes {
            return Err(DAMAGED);
        }
        let index = (number - 1) % self.ext.inodes_per_group;
        let d = self.descriptor(tx, (number - 1) / self.ext.inodes_per_group)?;
        let offset = index as usize * self.ext.inode_size;
        let block = self.locations(&d)[2] + (offset / self.bs()) as u64;
        Ok((block, offset % self.bs()))
    }

    /// Seed for checksums of things that belong to an inode.
    fn inode_seed(&self, node: &Node) -> u32 {
        let c = crc32c::update(self.seed, &node.number.to_le_bytes());
        crc32c::update(c, &node.generation().to_le_bytes())
    }

    /// (checksum, whether the high half is stored)
    fn inode_checksum(&self, node: &Node) -> (u32, bool) {
        let mut raw = node.raw.clone();
        let high = raw.len() > 128 && rd16(&raw, 0x80) >= 4;
        wr16(&mut raw, 0x7C, 0);
        if high {
            wr16(&mut raw, 0x82, 0);
        }
        (crc32c::update(self.inode_seed(node), &raw), high)
    }

    fn load(&self, tx: &Tx, number: u32) -> Result<Node> {
        let (block, at) = self.inode_place(tx, number)?;
        let data = self.peek(tx, block)?;
        let node = Node { number, raw: data[at..at + self.ext.inode_size].to_vec() };
        if self.metadata_csum() {
            let (sum, high) = self.inode_checksum(&node);
            let stored = split16(&node.raw, 0x7C, high.then_some(0x82));
            if stored != if high { sum } else { sum & 0xFFFF } {
                return Err(CHECKSUM);
            }
        }
        Ok(node)
    }

    fn store(&self, tx: &mut Tx, node: &mut Node) -> Result<()> {
        if self.metadata_csum() {
            let (sum, high) = self.inode_checksum(node);
            set_split16(&mut node.raw, 0x7C, high.then_some(0x82), sum);
        }
        let (block, at) = self.inode_place(tx, node.number)?;
        self.get(tx, block)?[at..at + node.raw.len()].copy_from_slice(&node.raw);
        Ok(())
    }

    fn inode_bitmap(&self, tx: &Tx, d: &[u8]) -> Result<Vec<u8>> {
        let per = self.ext.inodes_per_group as usize;
        let map = if self.flags_of(d) & INODE_UNINIT != 0 {
            let mut map = alloc::vec![0u8; self.bs()];
            for i in per..self.bs() * 8 {
                set_bit(&mut map, i, true);
            }
            map
        } else {
            let map = self.peek(tx, self.locations(d)[1])?;
            if !self.bitmap_checksum_ok(d, &map, self.ext.inodes_per_group, 0x1A, 0x3A) {
                return Err(CHECKSUM);
            }
            map
        };
        if (0..per).filter(|&i| !bit(&map, i)).count() != self.free_inodes_of(d) as usize {
            return Err("damaged ext4: inode bitmap and free count disagree");
        }
        Ok(map)
    }

    /// A new, zeroed inode record with its number and generation.
    fn allocate_inode(&self, tx: &mut Tx, goal: u32, directory: bool) -> Result<Node> {
        let per = self.ext.inodes_per_group;
        for i in 0..self.groups {
            let group = ((goal as u64 + i as u64) % self.groups as u64) as u32;
            let mut d = self.descriptor(tx, group)?;
            let free = self.free_inodes_of(&d);
            if free == 0 {
                continue;
            }
            let mut map = self.inode_bitmap(tx, &d)?;
            let found = (0..per).find(|&i| {
                !bit(&map, i as usize) && group as u64 * per as u64 + i as u64 + 1 >= self.first_inode as u64
            });
            let Some(index) = found else { continue };
            let number = group * per + index + 1;
            let flags = self.flags_of(&d);
            // Inodes past `used` have never been written.
            let used = if !self.group_csum() {
                per
            } else if flags & INODE_UNINIT != 0 {
                0
            } else {
                per.checked_sub(self.unused_inodes_of(&d)).ok_or(DAMAGED)?
            };
            if index > used && flags & INODE_ZEROED == 0 {
                return Err(DAMAGED);
            }
            let (block, at) = self.inode_place(tx, number)?;
            let old = &self.peek(tx, block)?[at..at + self.ext.inode_size];
            if index < used && rd16(old, 0x1A) != 0 && rd32(old, 0x14) == 0 {
                return Err("damaged ext4: live inode marked free");
            }
            let generation = rd32(old, 0x64).wrapping_add((crate::cpu::rdtsc() as u32) | 1);

            set_bit(&mut map, index as usize, true);
            tx.free_inodes = tx.free_inodes.checked_sub(1).ok_or(DAMAGED)?;
            set_split16(&mut d, 0x0E, self.wide().then_some(0x2E), free - 1);
            if directory {
                let n = self.directories_of(&d).saturating_add(1);
                set_split16(&mut d, 0x10, self.wide().then_some(0x30), n);
            }
            if self.group_csum() {
                wr16(&mut d, 0x12, flags & !INODE_UNINIT);
                if index >= used {
                    set_split16(&mut d, 0x1C, self.wide().then_some(0x32), per - index - 1);
                }
            }
            self.set_bitmap_checksum(&mut d, &map, per, 0x1A, 0x3A);
            tx.blocks.insert(self.locations(&d)[1], map);
            self.set_descriptor(tx, group, d)?;

            let size = self.ext.inode_size;
            let mut node = Node { number, raw: alloc::vec![0u8; size] };
            wr32(&mut node.raw, 0x64, generation);
            if size > 128 {
                let wanted = rd16(&self.superblock, 0x15E) as usize;
                let extra = if wanted == 0 { 32 } else { wanted };
                wr16(&mut node.raw, 0x80, (extra.min(size - 128) & !3) as u16);
                if size >= 0x94 && extra >= 20 {
                    wr32(&mut node.raw, 0x90, self.time); // creation time
                }
            }
            wr32(&mut node.raw, 0x08, self.time);
            node.touch(self.time, true);
            return Ok(node);
        }
        Err("no free inodes")
    }

    fn release_inode(&self, tx: &mut Tx, number: u32, directory: bool) -> Result<()> {
        let per = self.ext.inodes_per_group;
        let (group, index) = ((number - 1) / per, (number - 1) % per);
        let mut d = self.descriptor(tx, group)?;
        let mut map = self.inode_bitmap(tx, &d)?;
        if !bit(&map, index as usize) {
            return Err(DAMAGED);
        }
        set_bit(&mut map, index as usize, false);
        tx.free_inodes = tx.free_inodes.saturating_add(1);
        let free = self.free_inodes_of(&d) + 1;
        set_split16(&mut d, 0x0E, self.wide().then_some(0x2E), free);
        if directory {
            let n = self.directories_of(&d).checked_sub(1).ok_or(DAMAGED)?;
            set_split16(&mut d, 0x10, self.wide().then_some(0x30), n);
        }
        self.set_bitmap_checksum(&mut d, &map, per, 0x1A, 0x3A);
        tx.blocks.insert(self.locations(&d)[1], map);
        self.set_descriptor(tx, group, d)
    }

    // ---- extent trees ----

    fn walk(
        &self,
        tx: &Tx,
        seed: u32,
        node: &[u8],
        depth: Option<u16>,
        out: &mut Vec<Extent>,
        index: &mut Vec<u64>,
    ) -> Result<()> {
        if node.len() < 12 || rd16(node, 0) != 0xF30A {
            return Err(DAMAGED);
        }
        let (entries, level) = (rd16(node, 2) as usize, rd16(node, 6));
        if entries > (node.len() - 12) / 12 || level > 5 || depth.is_some_and(|d| d != level) {
            return Err(DAMAGED);
        }
        for e in node[12..12 + entries * 12].chunks(12) {
            if level == 0 {
                let raw = rd16(e, 4) as u64;
                let unwritten = raw > 32768;
                let x = Extent {
                    logical: rd32(e, 0) as u64,
                    physical: (rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64,
                    length: if unwritten { raw - 32768 } else { raw },
                    unwritten,
                };
                let ordered = out.last().is_none_or(|p| p.logical + p.length <= x.logical);
                if x.length == 0 || !ordered || x.physical >= self.ext.blocks || out.len() >= 100_000 {
                    return Err(DAMAGED);
                }
                out.push(x);
            } else {
                let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
                if index.len() >= 4096 || index.contains(&child) {
                    return Err(DAMAGED);
                }
                index.push(child);
                let data = self.peek(tx, child)?;
                if self.metadata_csum() {
                    let tail = 12 + rd16(&data, 4) as usize * 12;
                    if tail + 4 > data.len() || rd32(&data, tail) != crc32c::update(seed, &data[..tail]) {
                        return Err(CHECKSUM);
                    }
                }
                self.walk(tx, seed, &data, Some(level - 1), out, index)?;
            }
        }
        Ok(())
    }

    /// All extents and all tree blocks of an inode.
    fn extents(&self, tx: &Tx, node: &Node) -> Result<(Vec<Extent>, Vec<u64>)> {
        let (mut out, mut index) = (Vec::new(), Vec::new());
        self.walk(tx, self.inode_seed(node), &node.raw[0x28..0x28 + 60], None, &mut out, &mut index)?;
        Ok((out, index))
    }

    /// Writes a new extent tree into the inode: inline, or with up to four
    /// leaf blocks. Returns the number of leaf blocks.
    fn build_tree(&self, tx: &mut Tx, node: &mut Node, extents: &[Extent], goal: u32) -> Result<u64> {
        let header = |b: &mut [u8], entries: usize, max: usize, depth: u16| {
            wr16(b, 0, 0xF30A);
            wr16(b, 2, entries as u16);
            wr16(b, 4, max as u16);
            wr16(b, 6, depth);
        };
        let entry = |b: &mut [u8], at: usize, x: &Extent| {
            wr32(b, at, x.logical as u32);
            wr16(b, at + 4, (x.length + if x.unwritten { 32768 } else { 0 }) as u16);
            wr16(b, at + 6, (x.physical >> 32) as u16);
            wr32(b, at + 8, x.physical as u32);
        };
        let mut root = [0u8; 60];
        let mut leaves = 0;
        if extents.len() <= 4 {
            header(&mut root, extents.len(), 4, 0);
            for (i, x) in extents.iter().enumerate() {
                entry(&mut root, 12 + i * 12, x);
            }
        } else {
            let per = (self.bs() - 12) / 12;
            let chunks: Vec<&[Extent]> = extents.chunks(per).collect();
            if chunks.len() > 4 {
                return Err("free space too fragmented");
            }
            header(&mut root, chunks.len(), 4, 1);
            let seed = self.inode_seed(node);
            for (i, chunk) in chunks.iter().enumerate() {
                let block = self.allocate(tx, 1, goal)?[0].0;
                let mut leaf = alloc::vec![0u8; self.bs()];
                header(&mut leaf, chunk.len(), per, 0);
                for (j, x) in chunk.iter().enumerate() {
                    entry(&mut leaf, 12 + j * 12, x);
                }
                if self.metadata_csum() {
                    let tail = 12 + per * 12;
                    let sum = crc32c::update(seed, &leaf[..tail]);
                    wr32(&mut leaf, tail, sum);
                }
                tx.fresh.insert(block);
                tx.blocks.insert(block, leaf);
                wr32(&mut root, 12 + i * 12, chunk[0].logical as u32);
                wr32(&mut root, 16 + i * 12, block as u32);
                wr16(&mut root, 20 + i * 12, (block >> 32) as u16);
                leaves += 1;
            }
        }
        node.raw[0x28..0x28 + 60].copy_from_slice(&root);
        let flags = node.flags() | EXTENTS;
        node.set_flags(flags);
        Ok(leaves)
    }

    /// Frees everything an inode's block map holds (not the xattr block).
    fn release_content(&self, tx: &mut Tx, node: &Node) -> Result<()> {
        if node.flags() & EXTENTS != 0 {
            let (extents, index) = self.extents(tx, node)?;
            for x in extents {
                self.release(tx, x.physical, x.length)?;
            }
            for block in index {
                self.release(tx, block, 1)?;
            }
            return Ok(());
        }
        let no_blocks = match node.kind() {
            TYPE_FILE | TYPE_DIR => false,
            TYPE_LINK => node.size() < 60,
            _ => true, // devices, pipes, sockets
        };
        if no_blocks || node.raw[0x28..0x28 + 60].iter().all(|&b| b == 0) {
            Ok(())
        } else {
            Err("block-mapped (pre-ext4) files cannot be changed")
        }
    }

    // ---- directories ----

    fn directory_blocks(&self, tx: &Tx, dir: &Node) -> Result<Vec<u64>> {
        let bs = self.bs() as u64;
        let size = dir.size();
        if dir.flags() & EXTENTS == 0 {
            return Err("block-mapped (pre-ext4) directories cannot be changed");
        }
        if size > MAX_DIR_BYTES {
            return Err("directory too large");
        }
        if size == 0 || size % bs != 0 {
            return Err(DAMAGED);
        }
        let mut out = Vec::new();
        for x in self.extents(tx, dir)?.0 {
            if x.unwritten || x.logical != out.len() as u64 || x.length > size / bs - x.logical {
                return Err(DAMAGED);
            }
            for i in 0..x.length {
                let block = x.physical + i;
                if block >= self.ext.blocks || self.is_reserved(block) {
                    return Err(DAMAGED);
                }
                out.push(block);
            }
        }
        if out.len() as u64 != size / bs {
            return Err(DAMAGED);
        }
        Ok(out)
    }

    fn records(&self, block: &[u8]) -> Result<Vec<Record>> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < block.len() {
            if at + 8 > block.len() {
                return Err(DAMAGED);
            }
            let r = Record {
                at,
                length: rd16(block, at + 4) as usize,
                inode: rd32(block, at),
                name_length: block[at + 6] as usize,
            };
            if r.length < 8 || r.length % 4 != 0 || at + r.length > block.len() || 8 + r.name_length > r.length {
                return Err(DAMAGED);
            }
            out.push(r);
            at += r.length;
        }
        Ok(out)
    }

    fn has_tail(&self, block: &[u8]) -> bool {
        let t = &block[block.len() - 12..];
        rd32(t, 0) == 0 && rd16(t, 4) == 12 && t[6] == 0 && t[7] == 0xDE
    }

    /// Bytes of a leaf block that hold entries.
    fn leaf_end(&self) -> usize {
        self.bs() - if self.metadata_csum() { 12 } else { 0 }
    }

    /// A directory block with verified checksum, and its records without the
    /// tail. None for hash index blocks of an htree directory.
    fn leaf(&self, tx: &Tx, dir: &Node, number: usize, block: u64) -> Result<Option<(Vec<u8>, Vec<Record>)>> {
        let data = self.peek(tx, block)?;
        let mut records = self.records(&data)?;
        let indexed = dir.flags() & INDEX != 0;
        // An index node looks like one empty record; the root like "." and ".."
        let index_node = records.len() == 1 && records[0].inode == 0 && records[0].length == self.bs();
        if indexed && number != 0 && index_node {
            return Ok(None);
        }
        if self.metadata_csum() && !(indexed && number == 0) {
            let end = self.leaf_end();
            if !self.has_tail(&data) || rd32(&data, end + 8) != crc32c::update(self.inode_seed(dir), &data[..end]) {
                return Err(CHECKSUM);
            }
            records.pop();
            if records.last().map_or(0, |r| r.at + r.length) != end {
                return Err(DAMAGED);
            }
        }
        Ok(Some((data, records)))
    }

    /// `store_leaf` for a block that was just allocated.
    fn store_new(&self, tx: &mut Tx, dir: &Node, block: u64, data: Vec<u8>) {
        self.store_leaf(tx, dir, block, data);
        tx.directories.remove(&block);
        tx.fresh.insert(block);
    }

    fn store_leaf(&self, tx: &mut Tx, dir: &Node, block: u64, mut data: Vec<u8>) {
        if self.metadata_csum() {
            let end = self.leaf_end();
            let sum = crc32c::update(self.inode_seed(dir), &data[..end]);
            wr32(&mut data, end + 8, sum);
        }
        tx.directories.insert(block);
        tx.blocks.insert(block, data);
    }

    /// Calls `found` for every live entry until it returns false.
    fn scan(&self, tx: &Tx, dir: &Node, mut found: impl FnMut(u32, &[u8]) -> bool) -> Result<()> {
        for (number, block) in self.directory_blocks(tx, dir)?.into_iter().enumerate() {
            let Some((data, records)) = self.leaf(tx, dir, number, block)? else { continue };
            for r in records {
                if r.inode != 0 && r.name_length != 0 && !found(r.inode, &data[r.at + 8..r.at + 8 + r.name_length]) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn find(&self, tx: &Tx, dir: &Node, name: &[u8]) -> Result<Option<u32>> {
        let mut result = None;
        self.scan(tx, dir, |inode, n| {
            if n == name {
                result = Some(inode);
            }
            result.is_none()
        })?;
        Ok(result)
    }

    /// The parent directory of `path` and the last component.
    fn parent<'p>(&self, tx: &Tx, path: &'p str) -> Result<(Node, &'p [u8])> {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let name = parts.pop().ok_or("cannot change the root directory")?.as_bytes();
        if name.len() > 255 || name == b"." || name == b".." || name.contains(&0) {
            return Err("invalid name");
        }
        let mut node = self.load(tx, ROOT)?;
        for part in parts {
            if node.kind() != TYPE_DIR {
                return Err("not a directory");
            }
            if node.flags() & 0x4000_0800 != 0 {
                return Err("encrypted or case-folded directory");
            }
            let number = self.find(tx, &node, part.as_bytes())?.ok_or("not found")?;
            node = self.load(tx, number)?;
        }
        if node.kind() != TYPE_DIR {
            return Err("not a directory");
        }
        if node.flags() & FROZEN != 0 {
            return Err("directory is protected (immutable, append-only, encrypted or similar)");
        }
        Ok((node, name))
    }

    fn goal_of(&self, node: &Node) -> u32 {
        (node.number - 1) / self.ext.inodes_per_group
    }

    /// Adds an entry; the caller stores `dir` afterwards.
    fn insert(&self, tx: &mut Tx, dir: &mut Node, name: &[u8], inode: u32, kind: u8) -> Result<()> {
        if dir.flags() & INDEX != 0 {
            return self.insert_indexed(tx, dir, name, inode, kind);
        }
        let need = record_size(name.len());
        let blocks = self.directory_blocks(tx, dir)?;
        for (number, &block) in blocks.iter().enumerate() {
            let Some((mut data, records)) = self.leaf(tx, dir, number, block)? else { return Err(DAMAGED) };
            for r in records {
                let used = if r.inode == 0 { 0 } else { record_size(r.name_length) };
                if r.length < used + need {
                    continue;
                }
                if used != 0 {
                    wr16(&mut data, r.at + 4, used as u16);
                }
                put_record(&mut data, r.at + used, r.length - used, inode, name, kind);
                self.store_leaf(tx, dir, block, data);
                return Ok(());
            }
        }
        // Every block is full: append one.
        let new = self.grow(tx, dir, &blocks, 1)?[0];
        let end = self.leaf_end();
        let mut data = alloc::vec![0u8; self.bs()];
        put_record(&mut data, 0, end, inode, name, kind);
        if self.metadata_csum() {
            put_record(&mut data, end, 12, 0, b"", 0xDE);
        }
        self.store_new(tx, dir, new, data);
        Ok(())
    }

    /// Appends `count` blocks to a directory (their content is up to the
    /// caller). At most once per directory and transaction.
    fn grow(&self, tx: &mut Tx, dir: &mut Node, blocks: &[u64], count: usize) -> Result<Vec<u64>> {
        let size = dir.size() + (count * self.bs()) as u64;
        if size > MAX_DIR_BYTES {
            return Err("directory too large");
        }
        let goal = self.goal_of(dir);
        let new: Vec<u64> = self
            .allocate(tx, count as u64, goal)?
            .into_iter()
            .flat_map(|(start, length)| start..start + length)
            .collect();
        let (mut extents, index) = self.extents(tx, dir)?;
        for (i, &block) in new.iter().enumerate() {
            match extents.last_mut() {
                Some(x) if x.physical + x.length == block && x.length < 32768 => x.length += 1,
                _ => extents.push(Extent {
                    logical: (blocks.len() + i) as u64,
                    physical: block,
                    length: 1,
                    unwritten: false,
                }),
            }
        }
        let leaves = self.build_tree(tx, dir, &extents, goal)?;
        for block in index {
            self.release(tx, block, 1)?;
        }
        dir.set_size(size);
        let xattr = (dir.xattr_block() != 0) as u64;
        dir.set_blocks((blocks.len() + count) as u64 + leaves + xattr, self.bs());
        Ok(new)
    }

    fn delete_entry(&self, tx: &mut Tx, dir: &Node, name: &[u8]) -> Result<()> {
        for (number, block) in self.directory_blocks(tx, dir)?.into_iter().enumerate() {
            let Some((mut data, records)) = self.leaf(tx, dir, number, block)? else { continue };
            let mut previous: Option<Record> = None;
            for r in records {
                if r.inode != 0 && &data[r.at + 8..r.at + 8 + r.name_length] == name {
                    // The root block of an htree has no tail to update.
                    if dir.flags() & INDEX != 0 && number == 0 {
                        return Err(DAMAGED);
                    }
                    match previous {
                        Some(p) => {
                            wr16(&mut data, p.at + 4, (p.length + r.length) as u16);
                            data[r.at..r.at + r.length].fill(0);
                        }
                        None => {
                            wr32(&mut data, r.at, 0);
                            data[r.at + 6..r.at + r.length].fill(0);
                        }
                    }
                    self.store_leaf(tx, dir, block, data);
                    return Ok(());
                }
                previous = Some(r);
            }
        }
        Err("not found")
    }

    // ---- operations ----

    /// Allocates blocks for `data` and points the inode's new tree at them.
    fn set_content<'a>(&self, tx: &mut Tx<'a>, node: &mut Node, data: &'a [u8], goal: u32) -> Result<()> {
        let bs = self.bs();
        let count = data.len().div_ceil(bs) as u64;
        let mut extents = Vec::new();
        let mut logical = 0;
        for (start, length) in self.allocate(tx, count, goal)? {
            extents.push(Extent { logical, physical: start, length, unwritten: false });
            let from = logical as usize * bs;
            let to = data.len().min((logical + length) as usize * bs);
            tx.data.push((start, &data[from..to]));
            logical += length;
        }
        let leaves = self.build_tree(tx, node, &extents, goal)?;
        node.set_size(data.len() as u64);
        let xattr = (node.xattr_block() != 0) as u64;
        node.set_blocks(count + leaves + xattr, bs);
        Ok(())
    }

    fn plan_write<'a>(&self, tx: &mut Tx<'a>, path: &str, data: &'a [u8]) -> Result<()> {
        if data.len() > MAX_WRITE {
            return Err("file too large (limit 32 MiB)");
        }
        let (mut dir, name) = self.parent(tx, path)?;
        let goal = self.goal_of(&dir);
        if let Some(number) = self.find(tx, &dir, name)? {
            // Replace the content; the inode (owner, mode, links) stays.
            let mut node = self.load(tx, number)?;
            match node.kind() {
                TYPE_FILE => {}
                TYPE_DIR => return Err("is a directory"),
                _ => return Err("not a regular file"),
            }
            if number < self.first_inode || node.links() == 0 {
                return Err(DAMAGED);
            }
            if node.flags() & FROZEN != 0 {
                return Err("file is protected (immutable, append-only, encrypted or similar)");
            }
            let old = Node { number, raw: node.raw.clone() };
            // New blocks first, so the old ones cannot be reused here.
            self.set_content(tx, &mut node, data, goal)?;
            self.release_content(tx, &old)?;
            // Like Linux: new content drops set-user-ID and set-group-ID.
            let mut mode = node.mode() & !0o4000;
            if mode & 0o010 != 0 {
                mode &= !0o2000;
            }
            wr16(&mut node.raw, 0, mode);
            node.touch(self.time, true);
            return self.store(tx, &mut node);
        }
        let mut node = self.allocate_inode(tx, goal, false)?;
        wr16(&mut node.raw, 0, TYPE_FILE | 0o644);
        self.inherit_owner(&mut node, &dir);
        node.set_links(1);
        self.set_content(tx, &mut node, data, goal)?;
        self.store(tx, &mut node)?;
        self.insert(tx, &mut dir, name, node.number, 1)?;
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }

    /// New files belong to root; set-group-ID directories pass on their group.
    fn inherit_owner(&self, node: &mut Node, dir: &Node) {
        if dir.mode() & 0o2000 != 0 {
            for at in [0x18, 0x7A] {
                node.raw[at..at + 2].copy_from_slice(&dir.raw[at..at + 2]);
            }
        }
    }

    fn plan_mkdir(&self, tx: &mut Tx, path: &str) -> Result<()> {
        let (mut dir, name) = self.parent(tx, path)?;
        if self.find(tx, &dir, name)?.is_some() {
            return Err("already exists");
        }
        let links = dir.links();
        let nlink = self.ro_compat & DIR_NLINK != 0;
        if links >= MAX_LINKS {
            return Err("too many subdirectories");
        }
        let goal = self.goal_of(&dir);
        let mut node = self.allocate_inode(tx, goal, true)?;
        wr16(&mut node.raw, 0, TYPE_DIR | 0o755 | (dir.mode() & 0o2000));
        self.inherit_owner(&mut node, &dir);
        node.set_links(2);
        let block = self.allocate(tx, 1, goal)?[0].0;
        self.build_tree(tx, &mut node, &[Extent { logical: 0, physical: block, length: 1, unwritten: false }], goal)?;
        node.set_size(self.bs() as u64);
        node.set_blocks(1, self.bs());
        let end = self.leaf_end();
        let mut data = alloc::vec![0u8; self.bs()];
        put_record(&mut data, 0, 12, node.number, b".", 2);
        put_record(&mut data, 12, end - 12, dir.number, b"..", 2);
        if self.metadata_csum() {
            put_record(&mut data, end, 12, 0, b"", 0xDE);
        }
        self.store_new(tx, &node, block, data);
        self.store(tx, &mut node)?;
        self.insert(tx, &mut dir, name, node.number, 2)?;
        // A link count of 1 means "too many to count" (dir_nlink).
        if !(nlink && links == 1) {
            dir.set_links(links + 1);
        }
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }

    fn plan_remove(&self, tx: &mut Tx, path: &str) -> Result<()> {
        tx.unlink = true;
        let (mut dir, name) = self.parent(tx, path)?;
        let number = self.find(tx, &dir, name)?.ok_or("not found")?;
        if number < self.first_inode || number == dir.number || (dir.number == ROOT && name == b"lost+found") {
            return Err("refusing to remove a system file");
        }
        let mut node = self.load(tx, number)?;
        if node.flags() & FROZEN != 0 {
            return Err("file is protected (immutable, append-only, encrypted or similar)");
        }
        let directory = node.kind() == TYPE_DIR;
        if directory {
            let mut empty = true;
            let mut parent_matches = false;
            self.scan(tx, &node, |inode, n| {
                if n == b".." {
                    parent_matches = inode == dir.number;
                } else if n != b"." {
                    empty = false;
                }
                empty
            })?;
            if !empty {
                return Err("directory not empty");
            }
            if !parent_matches || node.links() > 2 {
                return Err(DAMAGED);
            }
        }
        if node.links() == 0 {
            return Err(DAMAGED);
        }
        self.delete_entry(tx, &dir, name)?;
        if directory || node.links() == 1 {
            if node.xattr_block() != 0 {
                return Err("cannot delete: has an external attribute block");
            }
            self.release_content(tx, &node)?;
            self.release_inode(tx, number, directory)?;
            let extents = node.flags() & EXTENTS != 0;
            node.raw[0x28..0x28 + 60].fill(0);
            if extents {
                wr16(&mut node.raw, 0x28, 0xF30A);
                wr16(&mut node.raw, 0x2C, 4);
            }
            node.set_links(0);
            node.set_size(0);
            node.set_blocks(0, self.bs());
            wr32(&mut node.raw, 0x14, self.time); // deletion time
        } else {
            let links = node.links() - 1;
            node.set_links(links);
        }
        node.touch(self.time, false);
        self.store(tx, &mut node)?;
        if directory {
            let links = dir.links();
            if links > 2 {
                dir.set_links(links - 1);
            } else if links != 1 {
                return Err(DAMAGED);
            }
        }
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }

    // ---- positional operations ----

    /// The inode of a regular file that may be changed in place.
    fn file_node(&self, tx: &Tx, path: &str) -> Result<Node> {
        let (dir, name) = self.parent(tx, path)?;
        let number = self.find(tx, &dir, name)?.ok_or("not found")?;
        let node = self.load(tx, number)?;
        match node.kind() {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            _ => return Err("not a regular file"),
        }
        if number < self.first_inode || node.links() == 0 {
            return Err(DAMAGED);
        }
        if node.flags() & FROZEN != 0 {
            return Err("file is protected (immutable, append-only, encrypted or similar)");
        }
        if node.flags() & EXTENTS == 0 {
            return Err("block-mapped (pre-ext4) files cannot be changed");
        }
        Ok(node)
    }

    /// Replaces the file blocks of `new` in `extents` (splitting what it overlaps) and merges neighbours.
    fn splice(extents: &mut Vec<Extent>, new: Extent) {
        let (ns, ne) = (new.logical, new.logical + new.length);
        let mut out: Vec<Extent> = Vec::with_capacity(extents.len() + 2);
        let mut inserted = false;
        for &x in extents.iter() {
            let (xs, xe) = (x.logical, x.logical + x.length);
            if xe <= ns {
                out.push(x);
                continue;
            }
            if !inserted && xs >= ne {
                out.push(new);
                inserted = true;
            }
            if xs >= ne {
                out.push(x);
                continue;
            }
            if xs < ns {
                out.push(Extent { length: ns - xs, ..x });
            }
            if !inserted {
                out.push(new);
                inserted = true;
            }
            if xe > ne {
                out.push(Extent { logical: ne, physical: x.physical + (ne - xs), length: xe - ne, ..x });
            }
        }
        if !inserted {
            out.push(new);
        }
        extents.clear();
        for x in out {
            let max = if x.unwritten { 32767 } else { 32768 };
            match extents.last_mut() {
                Some(l)
                    if l.unwritten == x.unwritten
                        && l.logical + l.length == x.logical
                        && l.physical + l.length == x.physical
                        && l.length + x.length <= max =>
                {
                    l.length += x.length
                }
                _ => extents.push(x),
            }
        }
    }

    /// Installs a changed extent list: new tree, old tree blocks freed, block count updated.
    fn replace_tree(
        &self,
        tx: &mut Tx,
        node: &mut Node,
        extents: &[Extent],
        old_index: Vec<u64>,
        goal: u32,
    ) -> Result<()> {
        let leaves = self.build_tree(tx, node, extents, goal)?;
        for block in old_index {
            self.release(tx, block, 1)?;
        }
        let blocks: u64 = extents.iter().map(|x| x.length).sum();
        node.set_blocks(blocks + leaves + (node.xattr_block() != 0) as u64, self.bs());
        Ok(())
    }

    /// Touches the inode and stores it if anything changed.
    fn finish_node(&self, tx: &mut Tx, mut node: Node, before: &[u8]) -> Result<()> {
        node.touch(self.time, true);
        if node.raw != before {
            self.store(tx, &mut node)?;
        }
        Ok(())
    }

    fn plan_write_at<'a>(&self, tx: &mut Tx<'a>, path: &str, offset: u64, data: &'a [u8]) -> Result<()> {
        const TOO_BIG: &str = "file too large";
        let mut node = self.file_node(tx, path)?;
        if data.is_empty() {
            return Ok(());
        }
        if data.len() > MAX_WRITE {
            return Err("write too large (limit 32 MiB per call)");
        }
        let before = node.raw.clone();
        let bs = self.bs() as u64;
        let end = offset.checked_add(data.len() as u64).ok_or(TOO_BIG)?;
        let (first, last) = (offset / bs, (end - 1) / bs);
        if last >= u32::MAX as u64 {
            return Err(TOO_BIG);
        }
        let goal = self.goal_of(&node);
        let (mut extents, index) = self.extents(tx, &node)?;

        // Pieces of [first, last]: (logical, physical, length, already written). Holes get physical = u64::MAX.
        let mut pieces: Vec<(u64, u64, u64, bool)> = Vec::new();
        let mut cursor = first;
        let skip = extents.partition_point(|x| x.logical + x.length <= first);
        for x in &extents[skip..] {
            if x.logical > last {
                break;
            }
            if x.logical > cursor {
                pieces.push((cursor, u64::MAX, x.logical - cursor, false));
                cursor = x.logical;
            }
            let stop = (x.logical + x.length).min(last + 1);
            pieces.push((cursor, x.physical + (cursor - x.logical), stop - cursor, !x.unwritten));
            cursor = stop;
        }
        if cursor <= last {
            pieces.push((cursor, u64::MAX, last + 1 - cursor, false));
        }
        let missing: u64 = pieces.iter().filter(|p| p.1 == u64::MAX).map(|p| p.2).sum();
        let mut fresh = self.allocate(tx, missing, goal)?.into_iter();
        let mut run = (0u64, 0u64);
        let mut resolved: Vec<(u64, u64, u64, bool)> = Vec::new();
        for &(logical, physical, length, written) in &pieces {
            if physical != u64::MAX {
                resolved.push((logical, physical, length, written));
                continue;
            }
            let (mut at, mut left) = (logical, length);
            while left > 0 {
                if run.1 == 0 {
                    run = fresh.next().ok_or(DAMAGED)?;
                }
                let n = left.min(run.1);
                resolved.push((at, run.0, n, false));
                run = (run.0 + n, run.1 - n);
                at += n;
                left -= n;
            }
        }
        for &(logical, physical, length, written) in &resolved {
            if physical.saturating_add(length) > self.ext.blocks
                || (physical..physical + length).any(|b| self.is_reserved(b))
            {
                return Err(DAMAGED);
            }
            if !written {
                Self::splice(&mut extents, Extent { logical, physical, length, unwritten: false });
            }
        }
        let changed = resolved.iter().any(|p| !p.3);

        // Blocks the write covers completely go straight from `data`; the (at most two) others are rebuilt.
        let full_from = if offset % bs == 0 { first } else { first + 1 };
        let full_to = if end % bs == 0 { last + 1 } else { last };
        for &(logical, physical, length, _) in &resolved {
            let (a, b) = (logical.max(full_from), (logical + length).min(full_to));
            if a < b {
                tx.data.push((physical + (a - logical), &data[(a * bs - offset) as usize..(b * bs - offset) as usize]));
            }
        }
        let mut partial = Vec::new();
        if offset % bs != 0 || (first == last && end % bs != 0) {
            partial.push(first);
        }
        if end % bs != 0 && last != first {
            partial.push(last);
        }
        for b in partial {
            let &(logical, physical, _, written) =
                resolved.iter().find(|p| p.0 <= b && b < p.0 + p.2).ok_or(DAMAGED)?;
            let block = physical + (b - logical);
            let mut buf = if written { self.ext.block(block)? } else { alloc::vec![0u8; self.bs()] };
            let (from, to) = (offset.max(b * bs), end.min((b + 1) * bs));
            buf[(from - b * bs) as usize..(to - b * bs) as usize]
                .copy_from_slice(&data[(from - offset) as usize..(to - offset) as usize]);
            tx.owned.push((block, buf));
        }

        if changed {
            self.replace_tree(tx, &mut node, &extents, index, goal)?;
        }
        if end > node.size() {
            node.set_size(end);
        }
        // Like Linux: changed content drops set-user-ID and set-group-ID.
        let mut mode = node.mode() & !0o4000;
        if mode & 0o010 != 0 {
            mode &= !0o2000;
        }
        wr16(&mut node.raw, 0, mode);
        self.finish_node(tx, node, &before)
    }

    fn plan_set_len(&self, tx: &mut Tx, path: &str, len: u64) -> Result<()> {
        let mut node = self.file_node(tx, path)?;
        let old = node.size();
        if len == old {
            return Ok(());
        }
        let before = node.raw.clone();
        let bs = self.bs() as u64;
        if len > old {
            if len.div_ceil(bs) >= u32::MAX as u64 {
                return Err("file too large");
            }
            node.set_size(len);
            return self.finish_node(tx, node, &before);
        }
        let keep = len.div_ceil(bs);
        let goal = self.goal_of(&node);
        let (extents, index) = self.extents(tx, &node)?;
        if len % bs != 0 {
            // Stale bytes behind the new end must not come back when the file grows again.
            let b = keep - 1;
            if let Some(x) =
                extents.iter().find(|x| x.logical <= b && b < x.logical + x.length).filter(|x| !x.unwritten)
            {
                let block = x.physical + (b - x.logical);
                let mut buf = self.ext.block(block)?;
                buf[(len % bs) as usize..].fill(0);
                tx.owned.push((block, buf));
            }
        }
        let mut kept = Vec::new();
        let mut freed = Vec::new();
        for &x in &extents {
            if x.logical >= keep {
                freed.push((x.physical, x.length));
            } else if x.logical + x.length > keep {
                let n = keep - x.logical;
                freed.push((x.physical + n, x.length - n));
                kept.push(Extent { length: n, ..x });
            } else {
                kept.push(x);
            }
        }
        if !freed.is_empty() {
            // New tree first, so its blocks cannot be ones that are freed here.
            self.replace_tree(tx, &mut node, &kept, index, goal)?;
            for (start, length) in freed {
                self.release(tx, start, length)?;
            }
        }
        node.set_size(len);
        self.finish_node(tx, node, &before)
    }

    // ---- writing it out ----

    fn write_block_run(&self, block: u64, data: &[u8]) -> Result<()> {
        let bs = self.bs();
        let count = data.len().div_ceil(bs) as u64;
        if block < self.ext.first_data_block || block >= self.ext.blocks || count > self.ext.blocks - block {
            return Err(DAMAGED);
        }
        let per = (bs / 512) as u64;
        let whole = data.len() / bs * bs;
        for (i, chunk) in data[..whole].chunks(64 * 1024).enumerate() {
            self.ext.volume.write(block * per + (i * 128) as u64, chunk)?;
        }
        if whole < data.len() {
            let mut last = alloc::vec![0u8; bs];
            last[..data.len() - whole].copy_from_slice(&data[whole..]);
            self.ext.volume.write((block + (whole / bs) as u64) * per, &last)?;
        }
        Ok(())
    }

    fn write_superblock(&mut self, clean: bool) -> Result<()> {
        let state = rd16(&self.superblock, 0x3A);
        wr16(&mut self.superblock, 0x3A, if clean { state | 1 } else { state & !1 });
        if self.metadata_csum() {
            let sum = crc32c::update(!0, &self.superblock[..0x3FC]);
            wr32(&mut self.superblock, 0x3FC, sum);
        }
        self.ext.volume.write(2, &self.superblock)?;
        self.ext.volume.flush()
    }

    fn write_metadata(&mut self, tx: &Tx) -> Result<()> {
        self.write_superblock(false)?;
        for directories in [tx.unlink, !tx.unlink] {
            for (&block, data) in &tx.blocks {
                if tx.directories.contains(&block) == directories
                    && !tx.fresh.contains(&block)
                    && !tx.ordered.contains(&block)
                {
                    self.write_block_run(block, data)?;
                }
            }
            self.ext.volume.flush()?;
        }
        for block in &tx.ordered {
            self.write_block_run(*block, tx.blocks.get(block).ok_or(DAMAGED)?)?;
            self.ext.volume.flush()?;
        }
        wr32(&mut self.superblock, 0x0C, tx.free_blocks as u32);
        if self.ext.incompat & super::IS_64BIT != 0 {
            wr32(&mut self.superblock, 0x158, (tx.free_blocks >> 32) as u32);
        }
        wr32(&mut self.superblock, 0x10, tx.free_inodes);
        self.write_superblock(true)
    }

    fn commit(&mut self, tx: Tx) -> Result<()> {
        // Content and new blocks go where nothing refers to yet.
        for &(block, data) in &tx.data {
            self.write_block_run(block, data)?;
        }
        for (block, data) in &tx.owned {
            self.write_block_run(*block, data)?;
        }
        for block in &tx.fresh {
            self.write_block_run(*block, tx.blocks.get(block).ok_or(DAMAGED)?)?;
        }
        self.ext.volume.flush()?;
        if tx.blocks.is_empty() {
            // Only content changed in place: no metadata to update.
            return Ok(());
        }
        let result = self.write_metadata(&tx);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn change<'a>(&mut self, plan: impl FnOnce(&Writer, &mut Tx<'a>) -> Result<()>) -> Result<()> {
        if self.failed {
            return Err("an earlier write failed: run e2fsck before writing again");
        }
        let mut tx = self.new_tx();
        plan(self, &mut tx)?;
        self.commit(tx)
    }
}

impl FileSystem for Writer {
    fn name(&self) -> &'static str {
        "ext4"
    }
    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        self.ext.list(path)
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        self.ext.read_file(path)
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.change(|w, tx| w.plan_write(tx, path, data))
    }
    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        self.ext.stat(path)
    }
    fn ranges(&self) -> bool {
        true
    }
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.ext.read_at(path, offset, out)
    }
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.change(|w, tx| w.plan_write_at(tx, path, offset, data))
    }
    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.change(|w, tx| w.plan_set_len(tx, path, len))
    }
    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.change(|w, tx| w.plan_mkdir(tx, path))
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        self.change(|w, tx| w.plan_remove(tx, path))
    }
    fn sync(&mut self) -> Result<()> {
        self.ext.volume.flush()
    }
}

/// Checks that everything about this filesystem can be maintained.
pub(super) fn mount(ext: Ext4, superblock: [u8; 1024]) -> Result<Box<dyn FileSystem>> {
    let sb = &superblock;
    let (compat, incompat, ro_compat) = (rd32(sb, 0x5C), rd32(sb, 0x60), rd32(sb, 0x64));
    if rd32(sb, 0x4C) != 1 {
        return Err("writing needs a revision 1 ext4 filesystem");
    }
    if incompat & FILETYPE == 0 || incompat & EXTENTS_FEATURE == 0 {
        return Err("writing needs ext4 (extents and filetype); mount read-only");
    }
    if compat & !COMPAT_OK != 0 || incompat & !INCOMPAT_OK != 0 || ro_compat & !RO_COMPAT_OK != 0 {
        return Err("this ext4 has features DerpOS cannot maintain; mount read-only");
    }
    if rd16(sb, 0x3A) != 1 || rd32(sb, 0xE8) != 0 || rd32(sb, 0x194) != 0 {
        return Err("ext4 is not clean (unclean, errors or orphans): run e2fsck or Linux first");
    }
    if ro_compat & METADATA_CSUM != 0 && (sb[0x175] != 1 || rd32(sb, 0x3FC) != crc32c::update(!0, &sb[..0x3FC])) {
        return Err(CHECKSUM);
    }
    let bs = ext.block_size;
    let blocks = rd32(sb, 4) as u64 | if incompat & super::IS_64BIT != 0 { (rd32(sb, 0x150) as u64) << 32 } else { 0 };
    let size_ok = incompat & super::IS_64BIT == 0 || ext.descriptor_size == 64;
    if bs > 4096 || blocks != ext.blocks || !size_ok {
        return Err("unsupported ext4 geometry for writing (or filesystem larger than the volume)");
    }
    let (bpg, ipg) = (ext.blocks_per_group as u64, ext.inodes_per_group as u64);
    if ext.first_data_block != (bs == 1024) as u64
        || blocks <= ext.first_data_block
        || bpg > bs as u64 * 8
        || ipg > bs as u64 * 8
        || bpg % 8 != 0
        || ipg % 8 != 0
        || rd32(sb, 0x24) as u64 != bpg // clusters per group
        || ext.inode_size * ipg as usize % bs != 0
    {
        return Err("damaged ext4 superblock");
    }
    let groups = (blocks - ext.first_data_block).div_ceil(bpg);
    if groups > 1 << 18 || groups * ipg != ext.inodes as u64 {
        return Err("unsupported or damaged ext4 group layout");
    }
    let seed = if incompat & CSUM_SEED != 0 { rd32(sb, 0x270) } else { crc32c::update(!0, &sb[0x68..0x78]) };
    let time = [0x2C, 0x30, 0x40, 0x108].iter().map(|&at| rd32(sb, at)).max().unwrap_or(0);
    let mut w = Writer {
        ext,
        superblock,
        compat,
        ro_compat,
        seed,
        groups: groups as u32,
        first_inode: rd32(&superblock, 0x54),
        reserved_areas: Vec::new(),
        // No clock driver: the latest time the superblock knows. Deletion
        // times must also not look like inode numbers (orphan list).
        time: time.max(1_767_225_600),
        failed: false,
    };
    if w.first_inode < 11 || w.first_inode > w.ext.inodes || w.time <= w.ext.inodes {
        return Err("damaged or unsupported ext4 superblock");
    }

    // Where the metadata is. This also verifies every group descriptor.
    let gdt_blocks = (groups * w.ext.descriptor_size as u64).div_ceil(bs as u64);
    let grown = if compat & RESIZE_INODE != 0 { rd16(&w.superblock, 0xCE) as u64 } else { 0 };
    let table_blocks = ipg * w.ext.inode_size as u64 / bs as u64;
    let mut areas = Vec::new();
    let tx = w.new_tx();
    for group in 0..w.groups {
        let backup = if compat & SPARSE_SUPER2 != 0 {
            group == 0 || group == rd32(&w.superblock, 0x24C) || group == rd32(&w.superblock, 0x250)
        } else {
            w.ext.group_has_super(group)
        };
        if backup {
            let start = w.group_start(group);
            areas.push((start, (start + 1 + gdt_blocks + grown).min(blocks)));
        }
        let d = w.descriptor(&tx, group)?;
        for (at, length) in w.locations(&d).into_iter().zip([1, 1, table_blocks]) {
            if at <= w.ext.first_data_block || at >= blocks || length > blocks - at {
                return Err("damaged ext4 group descriptor");
            }
            areas.push((at, at + length));
        }
    }
    let merge = |areas: &mut Vec<(u64, u64)>| {
        areas.sort_unstable();
        let mut out: Vec<(u64, u64)> = Vec::new();
        for &(from, to) in areas.iter() {
            match out.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    };
    w.reserved_areas = merge(&mut areas);

    if compat & HAS_JOURNAL != 0 {
        let number = rd32(&w.superblock, 0xE0);
        if number == 0 {
            return Err("external journal not supported for writing");
        }
        let journal = w.load(&tx, number)?;
        let (first, journal_areas) = if journal.flags() & EXTENTS != 0 {
            let (extents, index) = w.extents(&tx, &journal)?;
            let first = extents.first().filter(|x| x.logical == 0).ok_or(DAMAGED)?.physical;
            let mut list: Vec<(u64, u64)> =
                extents.iter().map(|x| (x.physical, x.physical.saturating_add(x.length))).collect();
            list.extend(index.iter().map(|&b| (b, b.saturating_add(1))));
            (first, list)
        } else {
            (rd32(&journal.raw, 0x28) as u64, Vec::new())
        };
        let header = w.ext.block(first)?;
        let big = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
        // Magic, then s_start (0: nothing to replay) and s_errno.
        if first == 0 || big(0) != 0xC03B_3998 {
            return Err("damaged ext4 journal");
        }
        if big(0x1C) != 0 || big(0x20) != 0 {
            return Err("ext4 journal is not empty: boot Linux once and shut it down cleanly");
        }
        areas = w.reserved_areas.clone();
        areas.extend(journal_areas);
        // No file operation may free or reuse journal blocks.
        w.reserved_areas = merge(&mut areas);
    }
    if w.load(&tx, ROOT)?.kind() != TYPE_DIR {
        return Err("damaged ext4: no root directory");
    }
    drop(tx);
    Ok(Box::new(w))
}
