//! Adding entries to hash-indexed (htree) directories.
//!
//! Block 0 is the root of the index; with `indirect_levels` 1 it points to
//! index nodes, which point to the leaf blocks. Without `largedir` there are no
//! deeper trees. The whole index is verified before anything is changed, and a
//! leaf must only hold names whose hashes belong there; that also catches a
//! hash function that disagrees with the one that built the directory.

use super::{CHECKSUM, DAMAGED, Node, Tx, Writer, put_record, record_size, wr16, wr32};
use super::{rd16, rd32};
use crate::block::Result;
use crate::crc32c;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// dir_index (compat feature).
const DIR_INDEX: u32 = 0x20;
// s_flags: how the name bytes enter the hash
const SIGNED_HASH: u32 = 1;
const UNSIGNED_HASH: u32 = 2;
/// Offset of the entry array in the root and in the other index blocks.
const ROOT_ENTRIES: usize = 32;
const NODE_ENTRIES: usize = 8;
const BAD: &str = "damaged ext4 directory index: refusing to write (run e2fsck)";
const INDEX_FULL: &str = "directory index full";

// ---- name hashes (as in Linux fs/ext4/hash.c) ----

fn tea(buf: &mut [u32; 4], data: &[u32; 8]) {
    let (mut b0, mut b1) = (buf[0], buf[1]);
    let [a, b, c, d, ..] = *data;
    let mut sum = 0u32;
    for _ in 0..16 {
        sum = sum.wrapping_add(0x9E37_79B9);
        b0 = b0.wrapping_add((b1 << 4).wrapping_add(a) ^ b1.wrapping_add(sum) ^ (b1 >> 5).wrapping_add(b));
        b1 = b1.wrapping_add((b0 << 4).wrapping_add(c) ^ b0.wrapping_add(sum) ^ (b0 >> 5).wrapping_add(d));
    }
    buf[0] = buf[0].wrapping_add(b0);
    buf[1] = buf[1].wrapping_add(b1);
}

fn half_md4(buf: &mut [u32; 4], data: &[u32; 8]) {
    const ORDER: [[usize; 8]; 3] = [[0, 1, 2, 3, 4, 5, 6, 7], [1, 3, 5, 7, 0, 2, 4, 6], [3, 7, 2, 6, 1, 5, 0, 4]];
    const SHIFT: [[u32; 4]; 3] = [[3, 7, 11, 19], [3, 5, 9, 13], [3, 9, 11, 15]];
    const ADD: [u32; 3] = [0, 0x5A82_7999, 0x6ED9_EBA1];
    let mut v = *buf;
    for round in 0..3 {
        for step in 0..8 {
            // a, d, c, b take turns
            let a = (4 - step % 4) % 4;
            let (x, y, z) = (v[(a + 1) % 4], v[(a + 2) % 4], v[(a + 3) % 4]);
            let f = match round {
                0 => z ^ (x & (y ^ z)),
                1 => (x & y).wrapping_add((x ^ y) & z),
                _ => x ^ y ^ z,
            };
            v[a] = v[a]
                .wrapping_add(f)
                .wrapping_add(data[ORDER[round][step]])
                .wrapping_add(ADD[round])
                .rotate_left(SHIFT[round][step % 4]);
        }
    }
    for (b, v) in buf.iter_mut().zip(v) {
        *b = b.wrapping_add(v);
    }
}

fn byte(b: u8, unsigned: bool) -> u32 {
    if unsigned { b as u32 } else { b as i8 as u32 }
}

/// The first `words` words of the rest of a name, padded with its length.
fn pack(name: &[u8], words: usize, unsigned: bool) -> [u32; 8] {
    let mut pad = name.len() as u32 | (name.len() as u32) << 8;
    pad |= pad << 16;
    let mut out = [pad; 8];
    for (i, chunk) in name[..name.len().min(words * 4)].chunks(4).enumerate() {
        out[i] = chunk.iter().fold(pad, |v, &b| byte(b, unsigned).wrapping_add(v << 8));
    }
    out
}

/// The major hash. `version`: 0 legacy, 1 half_md4, 2 tea.
fn name_hash(version: u8, unsigned: bool, seed: [u32; 4], name: &[u8]) -> u32 {
    let mut buf = if seed == [0; 4] { [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476] } else { seed };
    let hash = match version {
        0 => {
            let (mut h0, mut h1) = (0x12A3_FE2Du32, 0x37AB_E8F9u32);
            for &b in name {
                let mut h = h1.wrapping_add(h0 ^ byte(b, unsigned).wrapping_mul(7_152_373));
                if h & 0x8000_0000 != 0 {
                    h = h.wrapping_sub(0x7FFF_FFFF);
                }
                h1 = h0;
                h0 = h;
            }
            h0 << 1
        }
        1 => {
            for at in (0..name.len()).step_by(32) {
                half_md4(&mut buf, &pack(&name[at..], 8, unsigned));
            }
            buf[1]
        }
        _ => {
            for at in (0..name.len()).step_by(16) {
                tea(&mut buf, &pack(&name[at..], 4, unsigned));
            }
            buf[0]
        }
    };
    // The lowest bit marks continuations; the largest value means "end".
    match hash & !1 {
        0xFFFF_FFFE => 0xFFFF_FFFC,
        h => h,
    }
}

// ---- the index ----

/// One index block. The first entry's hash is not stored (its place holds
/// limit and count); here it is the lowest hash the block covers.
struct Index {
    /// Block number within the directory.
    block: usize,
    /// Where the entry array starts.
    offset: usize,
    data: Vec<u8>,
    /// (lowest hash, directory block)
    entries: Vec<(u32, usize)>,
}

struct Tree {
    version: u8,
    unsigned: bool,
    seed: [u32; 4],
    root: Index,
    /// Index nodes in root order; empty for a one-level tree.
    nodes: Vec<Index>,
}

impl Tree {
    fn hash(&self, name: &[u8]) -> u32 {
        name_hash(self.version, self.unsigned, self.seed, name)
    }

    /// The index block that points to the leaves covering `hash`, the entry in
    /// it, and the first hash after that leaf.
    fn find(&self, hash: u32) -> (Option<usize>, usize, Option<u32>) {
        let at = |index: &Index| index.entries.partition_point(|e| e.0 <= hash).saturating_sub(1);
        let (node, parent, mut next) = if self.nodes.is_empty() {
            (None, &self.root, None)
        } else {
            let n = at(&self.root);
            (Some(n), &self.nodes[n], self.root.entries.get(n + 1).map(|e| e.0))
        };
        let slot = at(parent);
        if let Some(e) = parent.entries.get(slot + 1) {
            next = Some(e.0);
        }
        (node, slot, next)
    }
}

/// A live entry of a leaf being rebuilt.
struct Item<'a> {
    hash: u32,
    inode: u32,
    kind: u8,
    name: &'a [u8],
}

/// Equal hashes may repeat only as marked continuations.
fn follows(previous: u32, next: u32) -> bool {
    next > previous || (next == previous && next & 1 != 0)
}

impl Writer {
    pub(super) fn index_limit(&self, offset: usize) -> usize {
        (self.bs() - offset) / 8 - self.metadata_csum() as usize
    }

    pub(super) fn index_checksum(&self, dir: &Node, data: &[u8], offset: usize, count: usize) -> u32 {
        let tail = offset + self.index_limit(offset) * 8;
        let c = crc32c::update(self.inode_seed(dir), &data[..offset + count * 8]);
        let c = crc32c::update(c, &data[tail..tail + 4]);
        crc32c::update(c, &[0; 4])
    }

    /// Verifies limit, count, checksum, order and child numbers.
    /// `low`..`high`: the hashes the parent assigns to this block.
    fn read_index(
        &self,
        dir: &Node,
        block: usize,
        data: Vec<u8>,
        offset: usize,
        blocks: usize,
        low: u32,
        high: Option<u32>,
    ) -> Result<Index> {
        let limit = self.index_limit(offset);
        let count = rd16(&data, offset + 2) as usize;
        if rd16(&data, offset) as usize != limit || count == 0 || count > limit {
            return Err(BAD);
        }
        if self.metadata_csum() && rd32(&data, offset + limit * 8 + 4) != self.index_checksum(dir, &data, offset, count)
        {
            return Err(CHECKSUM);
        }
        let mut entries: Vec<(u32, usize)> = Vec::with_capacity(count);
        for i in 0..count {
            let at = offset + i * 8;
            let hash = if i == 0 { low } else { rd32(&data, at) };
            let child = rd32(&data, at + 4) as usize;
            if child == 0 || child >= blocks {
                return Err(BAD);
            }
            // The first stored hash may equal the parent's.
            if i > 0 && !(if i == 1 { hash >= low } else { follows(entries[i - 1].0, hash) }) {
                return Err(BAD);
            }
            if high.is_some_and(|h| i > 0 && !(hash < h || follows(hash, h))) {
                return Err(BAD);
            }
            entries.push((hash, child));
        }
        Ok(Index { block, offset, data, entries })
    }

    /// The whole index. Every block is referenced at most once.
    fn read_tree(&self, tx: &Tx, dir: &Node, blocks: &[u64]) -> Result<Tree> {
        if self.compat & DIR_INDEX == 0 {
            return Err(BAD);
        }
        // No two directory blocks may share a disk block.
        if blocks.iter().collect::<BTreeSet<_>>().len() != blocks.len() {
            return Err(DAMAGED);
        }
        let bs = self.bs();
        let data = self.peek(tx, blocks[0])?;
        // "." and "..", the latter covering the rest of the block
        let dots = rd32(&data, 0) == dir.number
            && rd16(&data, 4) == 12
            && data[6] == 1
            && data[8] == b'.'
            && rd16(&data, 16) as usize == bs - 12
            && data[18] == 2
            && &data[20..22] == b"..";
        // reserved, hash version, info length, indirect levels, flags
        let (version, levels) = (data[28], data[30]);
        if !dots || rd32(&data, 24) != 0 || data[29] != 8 || data[31] != 0 {
            return Err(BAD);
        }
        if version > 2 {
            return Err("unsupported directory hash");
        }
        if levels > 1 {
            return Err("directory index is deeper than supported");
        }
        let flags = rd32(&self.superblock, 0x160);
        if flags & (SIGNED_HASH | UNSIGNED_HASH) == 0 {
            return Err("directory hash signedness unknown: mount it in Linux once");
        }
        let seed = [0, 4, 8, 12].map(|at| rd32(&self.superblock, 0xEC + at));
        let root = self.read_index(dir, 0, data, ROOT_ENTRIES, blocks.len(), 0, None)?;
        let mut used = BTreeSet::new();
        let mut nodes = Vec::new();
        if levels == 1 {
            for (i, &(low, child)) in root.entries.iter().enumerate() {
                if !used.insert(child) {
                    return Err(BAD);
                }
                let data = self.peek(tx, blocks[child])?;
                // looks like one unused record covering the block
                if rd32(&data, 0) != 0 || rd16(&data, 4) as usize != bs || data[6] != 0 {
                    return Err(BAD);
                }
                let high = root.entries.get(i + 1).map(|e| e.0);
                nodes.push(self.read_index(dir, child, data, NODE_ENTRIES, blocks.len(), low, high)?);
            }
        }
        let parents = if levels == 0 { core::slice::from_ref(&root) } else { &nodes[..] };
        for &(_, leaf) in parents.iter().flat_map(|p| &p.entries) {
            if !used.insert(leaf) {
                return Err(BAD);
            }
        }
        Ok(Tree { version, unsigned: flags & UNSIGNED_HASH != 0, seed, root, nodes })
    }

    /// Puts `index.entries` back into its block and updates the checksum.
    fn encode_index(&self, dir: &Node, index: &mut Index) {
        let (offset, limit, count) = (index.offset, self.index_limit(index.offset), index.entries.len());
        let data = &mut index.data;
        data[offset..offset + limit * 8].fill(0);
        for (i, &(hash, child)) in index.entries.iter().enumerate() {
            wr32(data, offset + i * 8, hash);
            wr32(data, offset + i * 8 + 4, child as u32);
        }
        wr16(data, offset, limit as u16);
        wr16(data, offset + 2, count as u16);
        if self.metadata_csum() {
            let sum = self.index_checksum(dir, data, offset, count);
            wr32(data, offset + limit * 8 + 4, sum);
        }
    }

    fn empty_node(&self, block: usize, entries: Vec<(u32, usize)>) -> Index {
        let mut data = alloc::vec![0u8; self.bs()];
        wr16(&mut data, 4, self.bs() as u16);
        Index { block, offset: NODE_ENTRIES, data, entries }
    }

    /// A leaf block holding `items`.
    fn pack_leaf(&self, items: &[Item]) -> Vec<u8> {
        let end = self.leaf_end();
        let mut data = alloc::vec![0u8; self.bs()];
        let mut at = 0;
        for (i, item) in items.iter().enumerate() {
            let length = if i + 1 == items.len() { end - at } else { record_size(item.name.len()) };
            put_record(&mut data, at, length, item.inode, item.name, item.kind);
            at += length;
        }
        if self.metadata_csum() {
            put_record(&mut data, end, 12, 0, b"", 0xDE);
        }
        data
    }

    /// Where to cut entries sorted by hash so that both halves fit and are as
    /// even as possible; preferably between different hashes.
    fn split_point(&self, items: &[Item]) -> Result<usize> {
        let total: usize = items.iter().map(|i| record_size(i.name.len())).sum();
        let mut low = 0;
        let mut best: Option<((bool, usize), usize)> = None;
        for k in 1..items.len() {
            low += record_size(items[k - 1].name.len());
            let larger = low.max(total - low);
            let key = (items[k].hash == items[k - 1].hash, larger);
            if larger <= self.leaf_end() && best.is_none_or(|b| key < b.0) {
                best = Some((key, k));
            }
        }
        best.map(|b| b.1).ok_or("cannot split the directory block")
    }

    /// Adds an entry to an indexed directory; the caller stores `dir`.
    pub(super) fn insert_indexed(&self, tx: &mut Tx, dir: &mut Node, name: &[u8], inode: u32, kind: u8) -> Result<()> {
        let blocks = self.directory_blocks(tx, dir)?;
        let mut tree = self.read_tree(tx, dir, &blocks)?;
        let hash = tree.hash(name);
        let (node, slot, next) = tree.find(hash);
        let parent = node.map_or(&tree.root, |n| &tree.nodes[n]);
        let (low, leaf) = parent.entries[slot];
        let block = blocks[leaf];

        let mut data = self.peek(tx, block)?;
        let mut records = self.records(&data)?;
        if self.metadata_csum() {
            let end = self.leaf_end();
            if !self.has_tail(&data) || rd32(&data, end + 8) != crc32c::update(self.inode_seed(dir), &data[..end]) {
                return Err(CHECKSUM);
            }
            records.pop();
            if records.last().map_or(0, |r| r.at + r.length) != end {
                return Err(DAMAGED);
            }
        }
        for r in records.iter().filter(|r| r.inode != 0) {
            let n = &data[r.at + 8..r.at + 8 + r.name_length];
            let h = tree.hash(n);
            if n.is_empty() || n == b"." || n == b".." || h < low & !1 || next.is_some_and(|x| h >= x) {
                return Err(BAD);
            }
        }

        // Room in the leaf the hash selects?
        let need = record_size(name.len());
        for r in &records {
            let used = if r.inode == 0 { 0 } else { record_size(r.name_length) };
            if r.length >= used + need {
                if used != 0 {
                    wr16(&mut data, r.at + 4, used as u16);
                }
                put_record(&mut data, r.at + used, r.length - used, inode, name, kind);
                self.store_leaf(tx, dir, block, data);
                return Ok(());
            }
        }

        // Split the leaf by hash.
        let mut items: Vec<Item> = records
            .iter()
            .filter(|r| r.inode != 0)
            .map(|r| {
                let name = &data[r.at + 8..r.at + 8 + r.name_length];
                Item { hash: tree.hash(name), inode: rd32(&data, r.at), kind: data[r.at + 7], name }
            })
            .collect();
        items.push(Item { hash, inode, kind, name });
        items.sort_by_key(|i| i.hash);
        let cut = self.split_point(&items)?;
        let separator = items[cut].hash | (items[cut].hash == items[cut - 1].hash) as u32;

        // Decide how the index grows before anything is allocated.
        let full = parent.entries.len() >= self.index_limit(parent.offset);
        if full && node.is_some() && tree.root.entries.len() >= self.index_limit(ROOT_ENTRIES) {
            return Err(INDEX_FULL);
        }
        let new = self.grow(tx, dir, &blocks, 1 + full as usize)?;
        let (new_leaf, new_node) = (blocks.len(), blocks.len() + 1);
        let upper = self.pack_leaf(&items[cut..]);
        let lower = self.pack_leaf(&items[..cut]);
        self.store_new(tx, dir, new[0], upper);

        // Existing index blocks to rewrite, parents first.
        let mut changed: Vec<Index> = Vec::new();
        let entry = (separator, new_leaf);
        match (node, full) {
            (None, false) => {
                tree.root.entries.insert(slot + 1, entry);
                changed.push(tree.root);
            }
            (Some(n), false) => {
                let mut parent = tree.nodes.swap_remove(n);
                parent.entries.insert(slot + 1, entry);
                changed.push(parent);
            }
            // The root is full: move its entries into a node below it.
            (None, true) => {
                let mut root = tree.root;
                let mut child = self.empty_node(new_node, core::mem::take(&mut root.entries));
                child.entries.insert(slot + 1, entry);
                self.encode_index(dir, &mut child);
                tx.fresh.insert(new[1]);
                tx.blocks.insert(new[1], child.data);
                root.entries.push((0, new_node));
                root.data[30] = 1; // indirect levels
                changed.push(root);
            }
            // A node is full: split it.
            (Some(n), true) => {
                let mut root = tree.root;
                let mut old = tree.nodes.swap_remove(n);
                let half = old.entries.len() / 2;
                let mut other = self.empty_node(new_node, old.entries.split_off(half));
                root.entries.insert(n + 1, (other.entries[0].0, new_node));
                if slot < half {
                    old.entries.insert(slot + 1, entry);
                } else {
                    other.entries.insert(slot - half + 1, entry);
                }
                self.encode_index(dir, &mut other);
                tx.fresh.insert(new[1]);
                tx.blocks.insert(new[1], other.data);
                changed.push(root);
                changed.push(old);
            }
        }
        for mut index in changed {
            self.encode_index(dir, &mut index);
            tx.ordered.push(blocks[index.block]);
            tx.blocks.insert(blocks[index.block], index.data);
        }
        // The old leaf loses entries only after the index leads to their copy.
        self.store_leaf(tx, dir, block, lower);
        tx.directories.remove(&block);
        tx.ordered.push(block);
        Ok(())
    }
}
