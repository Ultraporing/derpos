//! DerpFS, the native DerpOS filesystem (docs/derpfs.md).
//! One copy-on-write B+tree holds all metadata. Every operation is one
//! transaction that writes only to free blocks and then switches atomically
//! to the new state by writing one of two alternating superblocks. All
//! metadata blocks carry a CRC32C, every data extent a CRC32C of its blocks.
//! Every on-disk value is treated as untrusted (overflow checks are on, so
//! arithmetic on such values must not be able to overflow).

use crate::block::Result;
use crate::cpu;
use crate::crc32c::{self, crc32c};
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const BS: usize = 4096;
const SPB: u64 = 8; // sectors per block
const HDR: usize = 32;
const MAGIC: u32 = 0x4650_5244; // "DRPF"
const FS_MAGIC: &[u8; 8] = b"DerpFS\0\0";
const T_SUPER: u8 = 1;
const T_NODE: u8 = 2;
const T_BITMAP: u8 = 3;
const BMB_BYTES: usize = BS - HDR;
const BMB_BITS: u64 = BMB_BYTES as u64 * 8;
const AREA0: u64 = 16;
const MAX_HEIGHT: usize = 8;
const MAX_PTRS: usize = (BS - HDR) / 32;
const MAX_VALUE: usize = 1100;
const INLINE_MAX: usize = 1024;
const MAX_EXTENT: u64 = 256;
const ROOT_OID: u64 = 256;
const KIND_FILE: u16 = 1;
const KIND_DIR: u16 = 2;
const I_INODE: u64 = 1;
const I_DIRENT: u64 = 2;
const I_INLINE: u64 = 3;
const I_EXTENT: u64 = 4;
const OFF_MASK: u64 = 0x00FF_FFFF_FFFF_FFFF;
const INODE_SIZE: usize = 48;
const CACHE_SIZE: usize = 512;
const MAX_BLOCKS: u64 = 1 << 34; // 64 TiB; the bitmaps must also fit in memory
fn max_file() -> u64 {
    crate::mem::file_limit()
}

const DISK_FULL: &str = "disk full";
const NO_MEMORY: &str = "out of memory";
const BAD_POINTER: &str = "damaged DerpFS volume (bad node pointer)";

/// (oid, type << 56 | offset), ordered unsigned.
type Key = (u64, u64);
type Block = [u8; BS];

fn rd16(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn rd64(b: &[u8], at: usize) -> u64 {
    rd32(b, at) as u64 | (rd32(b, at + 4) as u64) << 32
}

fn wr16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// A zeroed buffer, or an error instead of a panic when the heap is too small.
fn zeroed<T: Clone + Default>(len: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| NO_MEMORY)?;
    v.resize(len, T::default());
    Ok(v)
}

/// Fills in the header and checksum of a metadata block.
fn seal(b: &mut [u8], block: u64, generation: u64, kind: u8) {
    wr32(b, 0, MAGIC);
    wr32(b, 4, 0);
    wr64(b, 8, block);
    wr64(b, 16, generation);
    b[24] = kind;
    wr32(b, 28, 0);
    let crc = crc32c(b);
    wr32(b, 4, crc);
}

fn block_ok(b: &[u8], block: u64, kind: u8) -> bool {
    // The checksum is computed with its own field set to 0.
    let crc = crc32c::update(crc32c::update(crc32c::update(!0, &b[..4]), &[0; 4]), &b[8..]);
    rd32(b, 0) == MAGIC && rd32(b, 4) == !crc && rd64(b, 8) == block && b[24] == kind
}

fn mkkey(oid: u64, kind: u64, offset: u64) -> Key {
    (oid, kind << 56 | (offset & OFF_MASK))
}

fn rdkey(b: &[u8], at: usize) -> Key {
    (rd64(b, at), rd64(b, at + 8))
}

fn wrkey(b: &mut [u8], at: usize, k: Key) {
    wr64(b, at, k.0);
    wr64(b, at + 8, k.1);
}

// ---------------------------------------------------------------- tree nodes

fn nitems(n: &[u8]) -> usize {
    rd16(n, 26)
}

fn set_nitems(n: &mut [u8], v: usize) {
    wr16(n, 26, v as u16);
}

/// Offset of pointer `i` of an internal node.
fn ptr_at(i: usize) -> usize {
    HDR + i * 32
}

/// (block, generation) of pointer `i`.
fn child_of(n: &[u8], i: usize) -> (u64, u64) {
    (rd64(n, ptr_at(i) + 16), rd64(n, ptr_at(i) + 24))
}

fn set_ptr(n: &mut [u8], i: usize, k: Key, child: u64, generation: u64) {
    wrkey(n, ptr_at(i), k);
    wr64(n, ptr_at(i) + 16, child);
    wr64(n, ptr_at(i) + 24, generation);
}

/// Checks that a node's records or pointers are well-formed.
fn node_valid(n: &[u8], level: usize) -> bool {
    let count = nitems(n);
    if n[25] as usize != level {
        return false;
    }
    if level > 0 {
        return (1..=MAX_PTRS).contains(&count) && (1..count).all(|i| rdkey(n, ptr_at(i - 1)) < rdkey(n, ptr_at(i)));
    }
    let mut pos = HDR;
    let mut last = None;
    for _ in 0..count {
        if pos + 18 > BS {
            return false;
        }
        let len = rd16(n, pos + 16);
        if len > MAX_VALUE || pos + 18 + len > BS {
            return false;
        }
        // Strictly increasing keys.
        let key = rdkey(n, pos);
        if last.is_some_and(|l| l >= key) {
            return false;
        }
        last = Some(key);
        pos += 18 + len;
    }
    true
}

/// (byte offset, index, equal) of the first record with key >= k.
fn leaf_find(n: &[u8], k: Key) -> (usize, usize, bool) {
    let (mut pos, mut i) = (HDR, 0);
    while i < nitems(n) {
        let key = rdkey(n, pos);
        if key >= k {
            return (pos, i, key == k);
        }
        pos += 18 + rd16(n, pos + 16);
        i += 1;
    }
    (pos, i, false)
}

fn leaf_end(n: &[u8]) -> usize {
    (0..nitems(n)).fold(HDR, |pos, _| pos + 18 + rd16(n, pos + 16))
}

/// Last pointer whose key is <= k, or 0.
fn ptr_find(n: &[u8], k: Key) -> usize {
    let mut i = 0;
    while i + 1 < nitems(n) && rdkey(n, ptr_at(i + 1)) <= k {
        i += 1;
    }
    i
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy, Default)]
struct Slot {
    block: u64,
    stamp: u32,
    valid: bool,
    dirty: bool,
}

/// The tree's mutable state; `committed` mirrors the newest superblock.
#[derive(Clone, Copy)]
struct State {
    root: u64,
    root_gen: u64,
    next_oid: u64,
    used: u64,
    height: usize,
}

/// Cache slots and pointer indices from the root to a leaf.
#[derive(Default)]
struct TreePath {
    node: [usize; MAX_HEIGHT],
    idx: [usize; MAX_HEIGHT],
}

struct Object {
    oid: u64,
    size: u64,
    kind: u16,
}

struct Found {
    child: u64,
    kind: u16,
    at: u64,
}

/// The result of a name lookup. `Missing` carries the first free dirent offset
/// for the name, or None if all probe slots are taken.
enum Lookup {
    Present(Found),
    Missing(Option<u64>),
}

/// An item copied out of the tree. Bytes of `value` past `len` are zero.
struct Item {
    key: Key,
    len: usize,
    value: [u8; MAX_VALUE],
}

impl Item {
    /// The name of a well-formed directory entry.
    fn dirent_name(&self) -> Result<&[u8]> {
        if self.len < 10 || self.len != 10 + self.value[9] as usize {
            return Err("damaged DerpFS volume (bad directory entry)");
        }
        Ok(&self.value[10..self.len])
    }
}

struct DerpFs {
    volume: Volume,
    writable: bool,
    failed: bool,
    total: u64,
    fixed: u64,
    generation: u64,
    txn: u64,
    cursor: u64,
    nb: usize,
    slot: usize,
    summary: u32,
    uuid: [u8; 16],
    label: [u8; 32],
    work: State,
    committed: State,
    // Bitmaps: working copy and the content of both on-disk areas.
    bits: Vec<u8>,
    area: [Vec<u8>; 2],
    area_crc: [Vec<u8>; 2], // u32 little-endian per bitmap block
    area_valid: [bool; 2],
    /// (start, count) freed by the running transaction: released at commit.
    pending: Vec<(u64, u64)>,
    slots: Vec<Slot>,
    cache: Vec<u8>, // CACHE_SIZE blocks
    clock: u32,
}

fn bit_get(map: &[u8], b: u64) -> bool {
    map[(b >> 3) as usize] >> (b & 7) & 1 != 0
}

fn bit_put(map: &mut [u8], b: u64, set: bool) {
    let mask = 1u8 << (b & 7);
    if set {
        map[(b >> 3) as usize] |= mask;
    } else {
        map[(b >> 3) as usize] &= !mask;
    }
}

impl DerpFs {
    // ------------------------------------------------------------ disk I/O

    fn check_range(&self, block: u64, bytes: usize) -> Result<()> {
        let count = (bytes / BS) as u64;
        if count == 0 || count > 65536 || block >= self.total || count > self.total - block {
            return Err("damaged DerpFS volume (block out of range)");
        }
        Ok(())
    }

    fn read_blocks(&self, block: u64, buf: &mut [u8]) -> Result<()> {
        self.check_range(block, buf.len())?;
        self.volume.read(block * SPB, buf)
    }

    fn write_blocks(&self, block: u64, buf: &[u8]) -> Result<()> {
        self.check_range(block, buf.len())?;
        if !self.writable || block < 1 {
            return Err("read-only");
        }
        self.volume.write(block * SPB, buf)
    }

    // ------------------------------------------------------------ node cache

    fn node(&self, i: usize) -> &[u8] {
        &self.cache[i * BS..(i + 1) * BS]
    }

    fn node_mut(&mut self, i: usize) -> &mut [u8] {
        &mut self.cache[i * BS..(i + 1) * BS]
    }

    /// A free or least recently used clean entry. Dirty entries stay until commit.
    fn cache_slot(&mut self) -> Result<usize> {
        if let Some(i) = self.slots.iter().position(|s| !s.valid) {
            return Ok(i);
        }
        let clock = self.clock;
        let best = (0..CACHE_SIZE)
            .filter(|&i| !self.slots[i].dirty)
            .max_by_key(|&i| clock.wrapping_sub(self.slots[i].stamp))
            .ok_or("transaction too large")?;
        self.slots[best].valid = false;
        Ok(best)
    }

    fn cache_forget(&mut self, start: u64, count: u64) {
        for s in &mut self.slots {
            if s.valid && s.block >= start && s.block - start < count {
                s.valid = false;
                s.dirty = false;
            }
        }
    }

    fn touch(&mut self, i: usize) {
        self.clock = self.clock.wrapping_add(1);
        self.slots[i].stamp = self.clock;
    }

    /// The cache slot of the verified node. A slot that is not dirty may be
    /// reused by the next call that loads or creates a node.
    fn node_get(&mut self, block: u64, generation: u64, level: usize) -> Result<usize> {
        if block < self.fixed || block >= self.total || level >= MAX_HEIGHT {
            return Err(BAD_POINTER);
        }
        let i = match self.slots.iter().position(|s| s.valid && s.block == block) {
            Some(i) => i,
            None => {
                let i = self.cache_slot()?;
                self.check_range(block, BS)?;
                self.volume.read(block * SPB, &mut self.cache[i * BS..(i + 1) * BS])?;
                if !block_ok(self.node(i), block, T_NODE) || !node_valid(self.node(i), level) {
                    return Err("damaged DerpFS volume (node checksum or structure)");
                }
                // Nothing on disk can be newer than the committed state.
                if rd64(self.node(i), 16) > self.generation {
                    return Err("damaged DerpFS volume (node generation)");
                }
                self.slots[i] = Slot { block, stamp: 0, valid: true, dirty: false };
                i
            }
        };
        if rd64(self.node(i), 16) != generation || self.node(i)[25] as usize != level {
            return Err("damaged DerpFS volume (node generation)");
        }
        self.touch(i);
        Ok(i)
    }

    // ------------------------------------------------------------ allocation

    /// The byte of blocks b..b+8 as used by the working copy or either area.
    fn used_byte(&self, b: u64) -> u8 {
        let at = (b >> 3) as usize;
        self.bits[at] | self.area[0][at] | self.area[1][at]
    }

    /// Free in the working bitmap and in both on-disk areas.
    fn block_free(&self, b: u64) -> bool {
        self.used_byte(b) >> (b & 7) & 1 == 0
    }

    /// Returns (first block, count) with 1 <= count <= want.
    fn alloc_blocks(&mut self, want: u64) -> Result<(u64, u64)> {
        let span = self.total - self.fixed;
        let (mut b, mut n) = (self.cursor, 0);
        while n < span {
            if b >= self.total || b < self.fixed {
                b = self.fixed;
            }
            if b & 7 == 0 && b + 8 <= self.total && self.used_byte(b) == 0xFF {
                n += 8;
                b += 8;
                continue;
            }
            if self.block_free(b) {
                let mut len = 1;
                while len < want && b + len < self.total && self.block_free(b + len) {
                    len += 1;
                }
                for i in 0..len {
                    bit_put(&mut self.bits, b + i, true);
                }
                self.work.used = self.work.used.saturating_add(len);
                self.cache_forget(b, len);
                self.cursor = b + len;
                return Ok((b, len));
            }
            n += 1;
            b += 1;
        }
        Err(DISK_FULL)
    }

    /// Releases blocks of the committed state at the next commit.
    fn pend_free(&mut self, start: u64, count: u64) -> Result<()> {
        if start < self.fixed || start >= self.total || count > self.total - start {
            return Err("damaged DerpFS volume (bad block range)");
        }
        self.pending.try_reserve(1).map_err(|_| NO_MEMORY)?;
        self.pending.push((start, count));
        Ok(())
    }

    /// Frees a tree node: at once if this transaction wrote it, else at commit.
    fn free_node(&mut self, block: u64, generation: u64) -> Result<()> {
        if generation != self.txn {
            return self.pend_free(block, 1);
        }
        if block < self.fixed || block >= self.total {
            return Err(BAD_POINTER);
        }
        bit_put(&mut self.bits, block, false);
        self.work.used = self.work.used.saturating_sub(1);
        self.cache_forget(block, 1);
        Ok(())
    }

    /// A new, empty, dirty node owned by this transaction: (slot, block).
    fn node_new(&mut self, level: usize) -> Result<(usize, u64)> {
        let (block, _) = self.alloc_blocks(1)?;
        let i = self.cache_slot()?;
        let txn = self.txn;
        let n = self.node_mut(i);
        n.fill(0);
        wr64(n, 8, block);
        wr64(n, 16, txn);
        n[24] = T_NODE;
        n[25] = level as u8;
        self.slots[i] = Slot { block, stamp: 0, valid: true, dirty: true };
        self.touch(i);
        Ok((i, block))
    }

    // ------------------------------------------------------------ tree: reading

    /// Descends to the leaf that would hold k. Also returns the smallest
    /// separator greater than k seen on the way: where the next leaf starts.
    fn descend(&mut self, k: Key) -> Result<(usize, Option<Key>)> {
        let (mut block, mut generation) = (self.work.root, self.work.root_gen);
        let mut bound = None;
        let mut level = self.work.height - 1;
        loop {
            let slot = self.node_get(block, generation, level)?;
            if level == 0 {
                return Ok((slot, bound));
            }
            let n = self.node(slot);
            let i = ptr_find(n, k);
            if i + 1 < nitems(n) {
                bound = Some(rdkey(n, ptr_at(i + 1)));
            }
            (block, generation) = child_of(n, i);
            level -= 1;
        }
    }

    /// The first item with key >= k.
    fn tree_next(&mut self, mut k: Key) -> Result<Option<Item>> {
        for _ in 0..1u32 << 24 {
            let (slot, bound) = self.descend(k)?;
            let n = self.node(slot);
            let (pos, idx, _) = leaf_find(n, k);
            if idx < nitems(n) {
                let len = rd16(n, pos + 16);
                let mut item = Item { key: rdkey(n, pos), len, value: [0; MAX_VALUE] };
                item.value[..len].copy_from_slice(&n[pos + 18..pos + 18 + len]);
                return Ok(Some(item));
            }
            match bound {
                Some(b) if b > k => k = b,
                _ => return Ok(None),
            }
        }
        Err("damaged DerpFS volume (tree loop)")
    }

    /// Exact lookup.
    fn tree_get(&mut self, k: Key) -> Result<Option<Item>> {
        Ok(self.tree_next(k)?.filter(|i| i.key == k))
    }

    // ------------------------------------------------------------ tree: writing

    /// Makes the child `idx` of the (dirty) parent, or the root, writable by
    /// copying it.
    fn cow(&mut self, parent: Option<usize>, idx: usize, level: usize) -> Result<usize> {
        let (block, generation) = match parent {
            Some(p) => child_of(self.node(p), idx),
            None => (self.work.root, self.work.root_gen),
        };
        if generation == self.txn {
            return self.node_get(block, generation, level);
        }
        let (c, copy) = self.node_new(level)?; // first: may evict clean nodes
        let n = self.node_get(block, generation, level)?;
        self.cache.copy_within(n * BS + 26..(n + 1) * BS, c * BS + 26); // nitems, records
        self.pend_free(block, 1)?;
        let txn = self.txn;
        match parent {
            Some(p) => {
                let n = self.node_mut(p);
                wr64(n, ptr_at(idx) + 16, copy);
                wr64(n, ptr_at(idx) + 24, txn);
            }
            None => {
                self.work.root = copy;
                self.work.root_gen = txn;
            }
        }
        Ok(c)
    }

    /// Copies the path from the root to the leaf for k. If `lower` is set, a
    /// key below a node's first separator lowers it, so that every separator
    /// stays <= the keys below it.
    fn descend_cow(&mut self, k: Key, lower: bool) -> Result<TreePath> {
        let mut path = TreePath::default();
        let (mut parent, mut pidx) = (None, 0);
        let height = self.work.height;
        for d in 0..height {
            let level = height - 1 - d;
            let slot = self.cow(parent, pidx, level)?;
            path.node[d] = slot;
            if level == 0 {
                break;
            }
            let i = ptr_find(self.node(slot), k);
            if lower && i == 0 && k < rdkey(self.node(slot), ptr_at(0)) {
                wrkey(self.node_mut(slot), ptr_at(0), k);
            }
            path.idx[d] = i;
            parent = Some(slot);
            pidx = i;
        }
        Ok(path)
    }

    /// Inserts a child pointer at position `pos` of the node at depth
    /// `depth - 1`, splitting upwards. Depth 0 means: above the root.
    fn insert_ptr(&mut self, path: &TreePath, depth: usize, pos: usize, k: Key, child: u64) -> Result<()> {
        let txn = self.txn;
        if depth == 0 {
            // new root above the old one
            if self.work.height >= MAX_HEIGHT {
                return Err("tree too deep");
            }
            let (r, block) = self.node_new(self.work.height)?;
            let (old, old_gen) = (self.work.root, self.work.root_gen);
            let n = self.node_mut(r);
            set_ptr(n, 0, (0, 0), old, old_gen);
            set_ptr(n, 1, k, child, txn);
            set_nitems(n, 2);
            self.work.root = block;
            self.work.root_gen = txn;
            self.work.height += 1;
            return Ok(());
        }
        let d = depth - 1;
        let slot = path.node[d];
        let count = nitems(self.node(slot));
        if pos > count || count > MAX_PTRS {
            return Err(BAD_POINTER);
        }
        if count < MAX_PTRS {
            let n = self.node_mut(slot);
            n.copy_within(ptr_at(pos)..ptr_at(count), ptr_at(pos + 1));
            set_ptr(n, pos, k, child, txn);
            set_nitems(n, count + 1);
            return Ok(());
        }
        let level = self.node(slot)[25] as usize;
        let (q, qblock) = self.node_new(level)?;
        let half = count / 2;
        self.cache.copy_within(slot * BS + ptr_at(half)..slot * BS + ptr_at(count), q * BS + ptr_at(0));
        set_nitems(self.node_mut(q), count - half);
        set_nitems(self.node_mut(slot), half);
        let (into, at) = if pos <= half { (slot, pos) } else { (q, pos - half) };
        let n = self.node_mut(into);
        let c = nitems(n);
        n.copy_within(ptr_at(at)..ptr_at(c), ptr_at(at + 1));
        set_ptr(n, at, k, child, txn);
        set_nitems(n, c + 1);
        let separator = rdkey(self.node(q), ptr_at(0));
        let next = if d > 0 { path.idx[d - 1] + 1 } else { 0 };
        self.insert_ptr(path, d, next, separator, qblock)
    }

    fn split_leaf(&mut self, path: &TreePath, d: usize) -> Result<()> {
        let l = path.node[d];
        let n = self.node(l);
        let (count, end) = (nitems(n), leaf_end(n));
        if count < 2 {
            return Err("item too large");
        }
        let (mut pos, mut s) = (HDR, 0);
        while s + 1 < count && pos - HDR < (end - HDR) / 2 {
            pos += 18 + rd16(n, pos + 16);
            s += 1;
        }
        if s == 0 {
            pos += 18 + rd16(n, pos + 16);
            s = 1;
        }
        let (r, rblock) = self.node_new(0)?;
        self.cache.copy_within(l * BS + pos..l * BS + end, r * BS + HDR);
        set_nitems(self.node_mut(r), count - s);
        set_nitems(self.node_mut(l), s);
        self.node_mut(l)[pos..end].fill(0);
        let separator = rdkey(self.node(r), HDR);
        let next = if d > 0 { path.idx[d - 1] + 1 } else { 0 };
        self.insert_ptr(path, d, next, separator, rblock)
    }

    fn tree_insert(&mut self, k: Key, value: &[u8]) -> Result<()> {
        let len = value.len();
        if len > MAX_VALUE {
            return Err("item too large");
        }
        for _ in 0..4 {
            let path = self.descend_cow(k, true)?;
            let d = self.work.height - 1;
            let n = self.node_mut(path.node[d]);
            let (pos, _, found) = leaf_find(n, k);
            if found {
                return Err("already exists");
            }
            let end = leaf_end(n);
            if end + 18 + len <= BS {
                n.copy_within(pos..end, pos + 18 + len);
                wrkey(n, pos, k);
                wr16(n, pos + 16, len as u16);
                n[pos + 18..pos + 18 + len].copy_from_slice(value);
                set_nitems(n, nitems(n) + 1);
                return Ok(());
            }
            self.split_leaf(&path, d)?;
        }
        Err("tree insert failed")
    }

    /// Removes pointer path.idx[d] from node d and frees its child; empty
    /// nodes go too.
    fn remove_ptr(&mut self, path: &TreePath, mut d: usize) -> Result<()> {
        loop {
            let slot = path.node[d];
            let (i, count) = (path.idx[d], nitems(self.node(slot)));
            if i >= count || count > MAX_PTRS {
                return Err(BAD_POINTER);
            }
            let (child, generation) = child_of(self.node(slot), i);
            self.free_node(child, generation)?;
            let n = self.node_mut(slot);
            n.copy_within(ptr_at(i + 1)..ptr_at(count), ptr_at(i));
            n[ptr_at(count - 1)..ptr_at(count)].fill(0);
            set_nitems(n, count - 1);
            if count > 1 {
                return Ok(());
            }
            if d == 0 {
                // everything is gone: the root becomes an empty leaf
                n[25] = 0;
                self.work.height = 1;
                return Ok(());
            }
            d -= 1;
        }
    }

    /// Merges a small leaf with a neighbour when both fit into one block.
    fn try_merge(&mut self, path: &mut TreePath, d: usize) -> Result<()> {
        let parent = path.node[d - 1];
        let (i, count) = (path.idx[d - 1], nitems(self.node(parent)));
        if count < 2 {
            return Ok(());
        }
        let a = if i + 1 < count { i } else { i - 1 };
        let b = a + 1;
        let other = if a == i { b } else { a };
        let (block, generation) = child_of(self.node(parent), other);
        let o = self.node_get(block, generation, 0)?;
        if leaf_end(self.node(o)) - HDR + leaf_end(self.node(path.node[d])) - HDR > BS - HDR {
            return Ok(());
        }
        let left = self.cow(Some(parent), a, 0)?; // the right one is only read, then freed
        let (block, generation) = child_of(self.node(parent), b);
        let right = self.node_get(block, generation, 0)?;
        let (lend, rend) = (leaf_end(self.node(left)), leaf_end(self.node(right)));
        if lend + (rend - HDR) > BS {
            return Err("damaged DerpFS volume (tree changed)");
        }
        let items = nitems(self.node(left)) + nitems(self.node(right));
        self.cache.copy_within(right * BS + HDR..right * BS + rend, left * BS + lend);
        set_nitems(self.node_mut(left), items);
        path.idx[d - 1] = b;
        self.remove_ptr(path, d - 1)
    }

    /// Replaces root nodes that have a single child by that child.
    fn collapse_root(&mut self) -> Result<()> {
        while self.work.height > 1 {
            let r = self.node_get(self.work.root, self.work.root_gen, self.work.height - 1)?;
            if nitems(self.node(r)) != 1 {
                break;
            }
            let (child, generation) = child_of(self.node(r), 0);
            self.free_node(self.work.root, self.work.root_gen)?;
            self.work.root = child;
            self.work.root_gen = generation;
            self.work.height -= 1;
        }
        Ok(())
    }

    /// Ok(false) if there is no such item.
    fn tree_delete(&mut self, k: Key) -> Result<bool> {
        if self.tree_get(k)?.is_none() {
            return Ok(false);
        }
        let mut path = self.descend_cow(k, false)?;
        let d = self.work.height - 1;
        let n = self.node_mut(path.node[d]);
        let end = leaf_end(n);
        let (pos, _, found) = leaf_find(n, k);
        if !found {
            return Err("damaged DerpFS volume (tree changed)");
        }
        let size = 18 + rd16(n, pos + 16);
        n.copy_within(pos + size..end, pos);
        n[end - size..end].fill(0);
        set_nitems(n, nitems(n) - 1);
        if d > 0 {
            let n = self.node(path.node[d]);
            if nitems(n) == 0 {
                self.remove_ptr(&path, d - 1)?;
            } else if leaf_end(n) - HDR < (BS - HDR) / 4 {
                self.try_merge(&mut path, d)?;
            }
        }
        self.collapse_root()?;
        Ok(true)
    }

    // ------------------------------------------------------------ transactions

    fn txn_abort(&mut self) {
        for s in &mut self.slots {
            if s.dirty {
                s.valid = false;
                s.dirty = false;
            }
        }
        self.bits.copy_from_slice(&self.area[self.slot]);
        self.pending.clear();
        self.work = self.committed;
    }

    fn super_block(&self, slot: usize) -> Block {
        let mut b = [0u8; BS];
        let nb = self.nb as u64;
        b[32..40].copy_from_slice(FS_MAGIC);
        wr32(&mut b, 40, 1);
        wr32(&mut b, 44, BS as u32);
        wr64(&mut b, 48, self.total);
        wr64(&mut b, 56, AREA0);
        wr64(&mut b, 64, AREA0 + nb);
        wr32(&mut b, 72, self.nb as u32);
        wr32(&mut b, 76, slot as u32);
        wr64(&mut b, 80, self.work.root);
        wr64(&mut b, 88, self.work.root_gen);
        wr32(&mut b, 96, self.work.height as u32);
        wr32(&mut b, 100, self.summary);
        wr64(&mut b, 104, self.work.next_oid);
        wr64(&mut b, 112, self.work.used);
        b[120..136].copy_from_slice(&self.uuid);
        b[136..168].copy_from_slice(&self.label);
        seal(&mut b, 1 + slot as u64, self.txn, T_SUPER);
        b
    }

    /// Nodes, then the bitmap area of the other slot, then its superblock.
    fn write_commit(&mut self) -> Result<()> {
        for i in 0..CACHE_SIZE {
            let s = self.slots[i];
            if !s.valid || !s.dirty {
                continue;
            }
            let txn = self.txn;
            seal(self.node_mut(i), s.block, txn, T_NODE); // keeps level and nitems
            self.write_blocks(s.block, self.node(i))?;
            self.slots[i].dirty = false;
        }
        for &(start, count) in &self.pending {
            for block in start..start + count {
                if bit_get(&self.bits, block) {
                    bit_put(&mut self.bits, block, false);
                    self.work.used = self.work.used.saturating_sub(1);
                }
            }
        }
        self.pending.clear();

        let s = self.slot ^ 1;
        let first = AREA0 + (s * self.nb) as u64;
        let mut scratch = [0u8; BS];
        for i in 0..self.nb {
            let range = i * BMB_BYTES..(i + 1) * BMB_BYTES;
            if self.area_valid[s] && self.bits[range.clone()] == self.area[s][range.clone()] {
                continue;
            }
            scratch[..HDR].fill(0);
            scratch[HDR..].copy_from_slice(&self.bits[range.clone()]);
            seal(&mut scratch, first + i as u64, self.txn, T_BITMAP);
            self.write_blocks(first + i as u64, &scratch)?;
            self.area[s][range].copy_from_slice(&scratch[HDR..]);
            self.area_crc[s][i * 4..i * 4 + 4].copy_from_slice(&scratch[4..8]);
        }
        self.summary = crc32c(&self.area_crc[s]);
        // Everything must be on the medium before the superblock refers to it.
        self.volume.flush()?;
        let sb = self.super_block(s);
        self.write_blocks(1 + s as u64, &sb)?;
        self.volume.flush()?;
        self.area_valid[s] = true;
        self.slot = s;
        self.generation = self.txn;
        self.committed = self.work;
        Ok(())
    }

    fn commit(&mut self) -> Result<()> {
        // After a failure the disk holds the old state (or, if only the last
        // flush failed, the new one); this session cannot continue.
        self.write_commit().inspect_err(|_| self.failed = true)
    }

    fn begin(&mut self) -> Result<()> {
        self.txn = self.generation.checked_add(1).ok_or("damaged DerpFS volume (generation)")?;
        Ok(())
    }

    /// Runs one operation as one transaction.
    fn transaction(&mut self, body: impl Fn(&mut DerpFs) -> Result<()>) -> Result<()> {
        if !self.writable {
            return Err("read-only (use: mount <volume> -w)");
        }
        if self.failed {
            return Err("an earlier write failed: remount the volume");
        }
        let mut retried = false;
        loop {
            self.begin()?;
            let Err(error) = body(self).and_then(|()| self.commit()) else { return Ok(()) };
            if self.failed {
                return Err(error);
            }
            self.txn_abort();
            if retried || error != DISK_FULL {
                return Err(error);
            }
            // Blocks freed by the previous operation are still held by the
            // older superblock. Committing the current state once more into
            // that slot releases them; then try again.
            retried = true;
            self.begin()?;
            self.commit()?;
        }
    }

    // ------------------------------------------------------------ objects

    /// (kind, size)
    fn read_inode(&mut self, oid: u64) -> Result<(u16, u64)> {
        let item = self.tree_get(mkkey(oid, I_INODE, 0))?.filter(|i| i.len == INODE_SIZE);
        let item = item.ok_or("damaged DerpFS volume (missing inode)")?;
        let (kind, size) = (rd16(&item.value, 0) as u16, rd64(&item.value, 8));
        if kind != KIND_FILE && kind != KIND_DIR {
            return Err("damaged DerpFS volume (bad inode)");
        }
        Ok((kind, size))
    }

    fn put_inode(&mut self, oid: u64, kind: u16, size: u64, parent: u64) -> Result<()> {
        let v = inode_value(kind, size, parent, self.txn);
        self.tree_delete(mkkey(oid, I_INODE, 0))?;
        self.tree_insert(mkkey(oid, I_INODE, 0), &v)
    }

    fn dir_lookup(&mut self, dir: u64, name: &[u8]) -> Result<Lookup> {
        let hash = name_hash(name);
        let mut k = mkkey(dir, I_DIRENT, hash);
        let first = k.1; // probe slots are first .. first + 7
        let mut taken = 0u32;
        for _ in 0..8 {
            let Some(item) = self.tree_next(k)? else { break };
            if item.key.0 != dir || item.key.1 >= first + 8 {
                break;
            }
            taken |= 1 << (item.key.1 - first);
            if item.dirent_name()? == name {
                let found = Found { child: rd64(&item.value, 0), kind: item.value[8] as u16, at: item.key.1 };
                return Ok(Lookup::Present(found));
            }
            k.1 = item.key.1 + 1;
        }
        Ok(Lookup::Missing((0..8).find(|i| taken & 1 << i == 0).map(|i| hash + i)))
    }

    fn resolve(&mut self, path: &str) -> Result<Object> {
        let (kind, size) = self.read_inode(ROOT_OID)?;
        if kind != KIND_DIR {
            return Err("damaged DerpFS volume (root is not a directory)");
        }
        let mut o = Object { oid: ROOT_OID, size, kind };
        for (depth, name) in path.split('/').filter(|p| !p.is_empty()).enumerate() {
            if o.kind != KIND_DIR {
                return Err("not a directory");
            }
            if name.len() > 255 || depth > 128 {
                return Err("not found");
            }
            let Lookup::Present(entry) = self.dir_lookup(o.oid, name.as_bytes())? else { return Err("not found") };
            let (kind, size) = self.read_inode(entry.child)?;
            if kind != entry.kind {
                return Err("damaged DerpFS volume (entry kind mismatch)");
            }
            o = Object { oid: entry.child, size, kind };
        }
        Ok(o)
    }

    /// Resolves the parent directory of path; also returns the last component.
    fn resolve_parent<'a>(&mut self, path: &'a str) -> Result<(Object, &'a str)> {
        let (parent, leaf) = path.rsplit_once('/').ok_or("invalid path")?;
        if path.len() >= 256 || leaf.is_empty() {
            return Err("invalid path");
        }
        let dir = self.resolve(parent)?;
        if dir.kind != KIND_DIR {
            return Err("not a directory");
        }
        if !valid_name(leaf) {
            return Err("invalid name (UTF-8, 1-255 bytes, no control characters)");
        }
        Ok((dir, leaf))
    }

    /// Deletes the inline data and extents of oid; extents are freed at commit.
    fn free_data(&mut self, oid: u64) -> Result<()> {
        for _ in 0..1u32 << 24 {
            let Some(item) = self.tree_next(mkkey(oid, I_INLINE, 0))? else { return Ok(()) };
            if item.key.0 != oid {
                return Ok(());
            }
            match item.key.1 >> 56 {
                I_EXTENT => {
                    let n = if item.len == 16 { rd32(&item.value, 8) as u64 } else { 0 };
                    if n == 0 || n > MAX_EXTENT {
                        return Err("damaged DerpFS volume (bad extent)");
                    }
                    self.pend_free(rd64(&item.value, 0), n)?;
                }
                I_INLINE => {}
                _ => return Err("damaged DerpFS volume (unknown item)"),
            }
            self.tree_delete(item.key)?;
        }
        Err("damaged DerpFS volume (too many extents)")
    }

    fn write_data(&mut self, oid: u64, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if data.len() <= INLINE_MAX {
            return self.tree_insert(mkkey(oid, I_INLINE, 0), data);
        }
        let mut off = 0;
        while off < data.len() {
            let want = ((data.len() - off).div_ceil(BS) as u64).min(MAX_EXTENT);
            let (start, got) = self.alloc_blocks(want)?;
            let chunk = &data[off..data.len().min(off + got as usize * BS)];
            let (full, tail) = chunk.split_at(chunk.len() / BS * BS);
            let mut crc = !0;
            if !full.is_empty() {
                self.write_blocks(start, full)?;
                crc = crc32c::update(crc, full);
            }
            if !tail.is_empty() {
                let mut padded = [0u8; BS];
                padded[..tail.len()].copy_from_slice(tail);
                self.write_blocks(start + (full.len() / BS) as u64, &padded)?;
                crc = crc32c::update(crc, &padded);
            }
            let mut v = [0u8; 16];
            wr64(&mut v, 0, start);
            wr32(&mut v, 8, got as u32);
            wr32(&mut v, 12, !crc);
            self.tree_insert(mkkey(oid, I_EXTENT, off as u64), &v)?;
            off += got as usize * BS;
        }
        Ok(())
    }

    /// Creates a directory entry for a new object and returns its oid.
    fn new_entry(&mut self, dir: u64, name: &str, kind: u16, free: Option<u64>) -> Result<u64> {
        let at = free.ok_or("too many names with the same hash")?;
        let oid = self.work.next_oid;
        self.work.next_oid = oid.checked_add(1).ok_or("damaged DerpFS volume (object ids)")?;
        let mut v = [0u8; 10 + 255];
        wr64(&mut v, 0, oid);
        v[8] = kind as u8;
        v[9] = name.len() as u8;
        v[10..10 + name.len()].copy_from_slice(name.as_bytes());
        self.tree_insert(mkkey(dir, I_DIRENT, at), &v[..10 + name.len()])?;
        Ok(oid)
    }

    fn do_write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let (dir, leaf) = self.resolve_parent(path)?;
        let oid = match self.dir_lookup(dir.oid, leaf.as_bytes())? {
            Lookup::Present(entry) => {
                // overwrite: the old data is released at commit
                if entry.kind == KIND_DIR {
                    return Err("is a directory");
                }
                self.free_data(entry.child)?;
                entry.child
            }
            Lookup::Missing(free) => self.new_entry(dir.oid, leaf, KIND_FILE, free)?,
        };
        self.write_data(oid, data)?;
        self.put_inode(oid, KIND_FILE, data.len() as u64, dir.oid)
    }

    fn do_mkdir(&mut self, path: &str) -> Result<()> {
        let (dir, leaf) = self.resolve_parent(path)?;
        let Lookup::Missing(free) = self.dir_lookup(dir.oid, leaf.as_bytes())? else {
            return Err("already exists");
        };
        let oid = self.new_entry(dir.oid, leaf, KIND_DIR, free)?;
        self.put_inode(oid, KIND_DIR, 0, dir.oid)
    }

    fn do_remove(&mut self, path: &str) -> Result<()> {
        const MISSING: &str = "damaged DerpFS volume (missing item)";
        if path == "/" {
            return Err("cannot remove the root directory");
        }
        let (dir, leaf) = self.resolve_parent(path)?;
        let Lookup::Present(entry) = self.dir_lookup(dir.oid, leaf.as_bytes())? else { return Err("not found") };
        let oid = entry.child;
        if entry.kind == KIND_DIR {
            let first = self.tree_next(mkkey(oid, I_DIRENT, 0))?;
            if first.is_some_and(|i| i.key.0 == oid && i.key.1 >> 56 == I_DIRENT) {
                return Err("directory not empty");
            }
        }
        if !self.tree_delete((dir.oid, entry.at))? {
            return Err(MISSING);
        }
        self.free_data(oid)?;
        if !self.tree_delete(mkkey(oid, I_INODE, 0))? {
            return Err(MISSING);
        }
        Ok(())
    }

    // ------------------------------------------------------------ mount

    /// Loads bitmap area s into memory and checks all blocks and the summary.
    fn load_area(&mut self, s: usize, summary: u32) -> bool {
        let mut b = [0u8; BS];
        for i in 0..self.nb {
            let block = AREA0 + (s * self.nb + i) as u64;
            if self.read_blocks(block, &mut b).is_err() || !block_ok(&b, block, T_BITMAP) {
                return false;
            }
            self.area[s][i * BMB_BYTES..(i + 1) * BMB_BYTES].copy_from_slice(&b[HDR..]);
            self.area_crc[s][i * 4..i * 4 + 4].copy_from_slice(&b[4..8]);
        }
        crc32c(&self.area_crc[s]) == summary
    }

    /// Reads what only a writable mount needs.
    fn load_bitmaps(&mut self, supers: &[Block; 2], max_blocks: u64) -> Result<()> {
        let bytes = self.nb * BMB_BYTES;
        self.bits = zeroed(bytes)?;
        self.area = [zeroed(bytes)?, zeroed(bytes)?];
        self.area_crc = [zeroed(self.nb * 4)?, zeroed(self.nb * 4)?];
        if !self.load_area(self.slot, self.summary) {
            return Err("damaged DerpFS volume (free space bitmap): mount read-only");
        }
        self.area_valid[self.slot] = true;
        let o = self.slot ^ 1;
        if super_valid(&supers[o], o, max_blocks)
            && rd64(&supers[o], 16) < self.generation
            && rd64(&supers[o], 48) == self.total
            && self.load_area(o, rd32(&supers[o], 100))
        {
            self.area_valid[o] = true;
        } else {
            // superseded or never written: rewrite it completely
            self.area[o].fill(0);
        }
        self.bits.copy_from_slice(&self.area[self.slot]);
        if !(0..self.fixed).all(|b| bit_get(&self.bits, b)) {
            return Err("damaged DerpFS volume (bitmap): mount read-only");
        }
        Ok(())
    }
}

fn inode_value(kind: u16, size: u64, parent: u64, generation: u64) -> [u8; INODE_SIZE] {
    let mut v = [0u8; INODE_SIZE];
    wr16(&mut v, 0, kind);
    wr32(&mut v, 4, 1); // nlink
    wr64(&mut v, 8, size);
    wr64(&mut v, 16, parent);
    wr64(&mut v, 40, generation);
    v
}

fn name_hash(name: &[u8]) -> u64 {
    let h = name.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
    h & 0x00FF_FFFF_FFFF_FFF8
}

/// 1..255 bytes, no control characters, not "." or "..". (&str is UTF-8.)
fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && s != "." && s != ".." && !s.bytes().any(|c| c < 0x20 || c == 0x7F || c == b'/')
}

/// Checks a superblock against the volume.
fn super_valid(b: &[u8], slot: usize, max_blocks: u64) -> bool {
    if !block_ok(b, 1 + slot as u64, T_SUPER)
        || &b[32..40] != FS_MAGIC
        || rd32(b, 40) != 1
        || rd32(b, 44) != BS as u32
        || rd32(b, 76) != slot as u32
    {
        return false;
    }
    let (total, nb, height) = (rd64(b, 48), rd32(b, 72) as u64, rd32(b, 96) as usize);
    if total > max_blocks || total > MAX_BLOCKS || nb != total.div_ceil(BMB_BITS) {
        return false;
    }
    let fixed = AREA0 + 2 * nb;
    total > fixed
        && rd64(b, 56) == AREA0
        && rd64(b, 64) == AREA0 + nb
        && (1..=MAX_HEIGHT).contains(&height)
        && rd64(b, 80) >= fixed
        && rd64(b, 80) < total
        && rd64(b, 88) <= rd64(b, 16)
        && rd64(b, 104) > ROOT_OID
        && rd64(b, 112) <= total
}

impl FileSystem for DerpFs {
    fn name(&self) -> &'static str {
        "DerpFS"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let dir = self.resolve(path)?;
        if dir.kind != KIND_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        let mut k = mkkey(dir.oid, I_DIRENT, 0);
        for _ in 0..1u32 << 24 {
            let Some(item) = self.tree_next(k)? else { return Ok(out) };
            if item.key.0 != dir.oid || item.key.1 >> 56 != I_DIRENT {
                return Ok(out);
            }
            let name = String::from_utf8_lossy(item.dirent_name()?).into_owned();
            let (kind, size) = self.read_inode(rd64(&item.value, 0))?;
            let kind = if kind == KIND_DIR { Kind::Directory } else { Kind::File };
            out.try_reserve(1).map_err(|_| NO_MEMORY)?;
            out.push(DirEntry { name, kind, size });
            k.1 = item.key.1 + 1; // the type byte is I_DIRENT: cannot overflow
        }
        Err("damaged DerpFS volume (directory loop)")
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        const DAMAGED: &str = "damaged DerpFS volume (bad file data)";
        let o = self.resolve(path)?;
        if o.kind != KIND_FILE {
            return Err("is a directory");
        }
        if o.size > max_file() {
            return Err("file too large");
        }
        let size = o.size as usize;
        let alloc = size.div_ceil(BS) * BS;
        let mut data: Vec<u8> = zeroed(alloc)?;
        let mut done = 0;
        let mut k = mkkey(o.oid, I_INLINE, 0);
        for _ in 0..1u32 << 20 {
            let Some(item) = self.tree_next(k)? else { break };
            if item.key.0 != o.oid {
                break;
            }
            let off = item.key.1 & OFF_MASK;
            match item.key.1 >> 56 {
                I_INLINE => {
                    // size <= alloc, so an item of the file's size fits
                    if off != 0 || item.len != size {
                        return Err(DAMAGED);
                    }
                    data[..size].copy_from_slice(&item.value[..size]);
                }
                I_EXTENT => {
                    let (start, n) = (rd64(&item.value, 0), rd32(&item.value, 8) as u64);
                    if item.len != 16
                        || off % BS as u64 != 0
                        || off < done
                        || n == 0
                        || n > MAX_EXTENT
                        || off + n * BS as u64 > alloc as u64
                        || start < self.fixed
                        || start >= self.total
                        || n > self.total - start
                    {
                        return Err(DAMAGED);
                    }
                    done = off + n * BS as u64;
                    let out = &mut data[off as usize..done as usize];
                    self.read_blocks(start, out)?;
                    if crc32c(out) != rd32(&item.value, 12) {
                        return Err("data checksum mismatch");
                    }
                }
                _ => return Err(DAMAGED),
            }
            let Some(next) = item.key.1.checked_add(1) else { break };
            k.1 = next;
        }
        data.truncate(size);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.transaction(|fs| fs.do_write_file(path, data))
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.transaction(|fs| fs.do_mkdir(path))
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.transaction(|fs| fs.do_remove(path))
    }
    // sync: nothing to do, every operation is committed and flushed on return.
}

/// Ok(None) means "this is not DerpFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 64 * SPB {
        return Ok(None);
    }
    let max_blocks = (volume.sectors - 1) / SPB;
    let mut supers = [[0u8; BS]; 2];
    let (mut magic, mut best) = (false, None::<usize>);
    for s in 0..2 {
        volume.read((1 + s as u64) * SPB, &mut supers[s])?;
        magic |= rd32(&supers[s], 0) == MAGIC && supers[s][24] == T_SUPER;
        if super_valid(&supers[s], s, max_blocks) && best.is_none_or(|b| rd64(&supers[s], 16) > rd64(&supers[b], 16)) {
            best = Some(s);
        }
    }
    let Some(slot) = best else {
        return if magic { Err("damaged DerpFS volume (no valid superblock)") } else { Ok(None) };
    };
    let sb = &supers[slot];
    let total = rd64(sb, 48);
    let nb = rd32(sb, 72) as usize;
    let work = State {
        root: rd64(sb, 80),
        root_gen: rd64(sb, 88),
        next_oid: rd64(sb, 104),
        used: rd64(sb, 112),
        height: rd32(sb, 96) as usize,
    };
    let fixed = AREA0 + 2 * nb as u64;
    let mut fs = Box::new(DerpFs {
        volume: volume.clone(),
        writable: false,
        failed: false,
        total,
        fixed,
        generation: rd64(sb, 16),
        txn: 0,
        cursor: fixed,
        nb,
        slot,
        summary: rd32(sb, 100),
        uuid: [0; 16],
        label: [0; 32],
        work,
        committed: work,
        bits: Vec::new(),
        area: [Vec::new(), Vec::new()],
        area_crc: [Vec::new(), Vec::new()],
        area_valid: [false; 2],
        pending: Vec::new(),
        slots: zeroed(CACHE_SIZE)?,
        cache: zeroed(CACHE_SIZE * BS)?,
        clock: 0,
    });
    fs.uuid.copy_from_slice(&sb[120..136]);
    fs.label.copy_from_slice(&sb[136..168]);
    if fs.read_inode(ROOT_OID)?.0 != KIND_DIR {
        return Err("damaged DerpFS volume (root directory)");
    }
    if writable {
        fs.load_bitmaps(&supers, max_blocks)?;
        fs.writable = true;
    }
    Ok(Some(fs))
}

// ---------------------------------------------------------------- mkfs

/// Formats the volume as an empty DerpFS, destroying its contents.
pub fn format(volume: &Volume) -> Result<()> {
    let total = volume.sectors.saturating_sub(1) / SPB;
    if volume.sectors < 1 || total > MAX_BLOCKS {
        return Err("volume too large");
    }
    let nb = total.div_ceil(BMB_BITS);
    let fixed = AREA0 + 2 * nb;
    let root = fixed;
    if total < fixed + 64 {
        return Err("volume too small");
    }
    let write = |block: u64, data: &Block| volume.write(block * SPB, data);

    // Wipe old signatures: the first 64 KiB and the last sector.
    let mut b = [0u8; BS];
    for block in 0..AREA0 {
        write(block, &b)?;
    }
    volume.write(volume.sectors - 1, &b[..512])?;

    // Root leaf with the root directory's inode.
    set_nitems(&mut b, 1);
    wrkey(&mut b, HDR, mkkey(ROOT_OID, I_INODE, 0));
    wr16(&mut b, HDR + 16, INODE_SIZE as u16);
    b[HDR + 18..HDR + 18 + INODE_SIZE].copy_from_slice(&inode_value(KIND_DIR, 0, ROOT_OID, 1));
    seal(&mut b, root, 1, T_NODE);
    write(root, &b)?;

    // Bitmap area 0: the fixed blocks and the root leaf are in use.
    let mut summary = !0;
    for i in 0..nb {
        b.fill(0);
        let first = i * BMB_BITS;
        for block in first..(root + 1).min(first + BMB_BITS) {
            bit_put(&mut b[HDR..], block - first, true);
        }
        seal(&mut b, AREA0 + i, 1, T_BITMAP);
        write(AREA0 + i, &b)?;
        summary = crc32c::update(summary, &b[4..8]);
    }
    volume.flush()?;

    // Superblock slot 0, generation 1. Slot 1 stays zero.
    b.fill(0);
    b[32..40].copy_from_slice(FS_MAGIC);
    wr32(&mut b, 40, 1);
    wr32(&mut b, 44, BS as u32);
    wr64(&mut b, 48, total);
    wr64(&mut b, 56, AREA0);
    wr64(&mut b, 64, AREA0 + nb);
    wr32(&mut b, 72, nb as u32);
    wr64(&mut b, 80, root);
    wr64(&mut b, 88, 1);
    wr32(&mut b, 96, 1);
    wr32(&mut b, 100, !summary);
    wr64(&mut b, 104, ROOT_OID + 1);
    wr64(&mut b, 112, root + 1);
    let mut seed = cpu::rdtsc() ^ cpu::ticks() << 32 ^ (volume.disk as u64) << 16 ^ volume.number as u64;
    for byte in &mut b[120..136] {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *byte = (seed >> 56) as u8;
    }
    b[126] = b[126] & 0x0F | 0x40;
    b[128] = b[128] & 0x3F | 0x80;
    b[136..142].copy_from_slice(b"DerpOS");
    seal(&mut b, 1, 1, T_SUPER);
    write(1, &b)?;
    volume.flush()
}
