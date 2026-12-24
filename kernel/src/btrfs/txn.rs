//! Changing trees in memory: copy on write down to a leaf, and rebuilding a leaf from its items. Nothing reaches the
//! disk before `commit`. Full blocks are split and empty ones dropped (`split`); half-empty ones are not merged.

use super::share::{RELOC_FLAG, shareable};
use super::tree::check_level;
use super::*;

pub(super) type Items = Vec<(Key, Vec<u8>)>;

/// A tree block that came into use or fell out of use in this transaction.
#[derive(Clone, Copy)]
pub(super) struct Event {
    pub taken: bool,
    pub bytenr: u64,
    pub level: u8,
    pub owner: u64,
}

pub(super) fn put64(block: &mut [u8], at: usize, value: u64) {
    block[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_key(block: &mut [u8], at: usize, key: Key) {
    put64(block, at, key.object);
    block[at + 8] = key.kind;
    put64(block, at + 9, key.offset);
}

pub(super) fn leaf_items(block: &[u8]) -> Result<Items> {
    let count = le32(block, 96)? as usize;
    if HEADER + count.saturating_mul(25) > block.len() {
        return Err(BAD);
    }
    (0..count)
        .map(|i| {
            let at = HEADER + i * 25;
            let (offset, size) = (le32(block, at + 17)? as usize, le32(block, at + 21)? as usize);
            let data = block.get(HEADER + offset..HEADER + offset + size).ok_or(BAD)?;
            Ok((Key::read(block, at)?, data.to_vec()))
        })
        .collect()
}

pub(super) fn fill_leaf(block: &mut [u8], items: &Items) -> Result<()> {
    let needed: usize = items.iter().map(|(_, data)| 25 + data.len()).sum();
    if HEADER + needed > block.len() {
        return Err("btrfs: a leaf overflows");
    }
    block[HEADER..].fill(0);
    let mut end = block.len() - HEADER;
    for (i, (key, data)) in items.iter().enumerate() {
        let at = HEADER + i * 25;
        end -= data.len();
        put_key(block, at, *key);
        block[at + 17..at + 21].copy_from_slice(&(end as u32).to_le_bytes());
        block[at + 21..at + 25].copy_from_slice(&(data.len() as u32).to_le_bytes());
        block[HEADER + end..HEADER + end + data.len()].copy_from_slice(data);
    }
    block[96..100].copy_from_slice(&(items.len() as u32).to_le_bytes());
    Ok(())
}

impl Btrfs {
    pub(super) fn root_of(&mut self, tree: u64) -> Result<Tree> {
        match tree {
            1 => return Ok(self.root_tree),
            CHUNK_TREE => return Ok(self.chunk_tree),
            _ => {}
        }
        if let Some(found) = self.trees.iter().find(|t| t.id == tree) {
            return Ok(*found);
        }
        let items = self.search(self.root_tree, Key::new(tree, ROOT_ITEM, 0), Key::new(tree, ROOT_ITEM, u64::MAX))?;
        let (_, root) = items.last().ok_or("btrfs: a tree is missing")?;
        let found = Tree { id: tree, bytenr: le64(root, 176)? };
        self.trees.push(found);
        Ok(found)
    }

    pub(super) fn set_root(&mut self, tree: u64, bytenr: u64) {
        if tree == 1 {
            self.root_tree.bytenr = bytenr;
        } else if tree == CHUNK_TREE {
            self.chunk_tree.bytenr = bytenr;
        } else if let Some(t) = self.trees.iter_mut().find(|t| t.id == tree) {
            t.bytenr = bytenr;
        }
    }

    /// A free block for `tree`. What this transaction frees is not handed out again before it is committed.
    pub(super) fn take_block(&mut self, tree: u64) -> Result<u64> {
        let size = self.node_size as u64;
        // the chunk tree has space of its own: it is what says where everything else is
        let free = if tree == CHUNK_TREE { &mut self.txn.system_free } else { &mut self.txn.free };
        for range in free {
            let start = range.0.next_multiple_of(size);
            if start + size <= range.1 {
                range.0 = start + size;
                return Ok(start);
            }
        }
        Err("btrfs: no free metadata space and no room on the disk for another chunk")
    }

    /// The writable copy of a tree block: itself if this transaction made it.
    fn cow(&mut self, bytenr: u64, tree: u64) -> Result<u64> {
        if self.txn.dirty.contains_key(&bytenr) {
            return Ok(bytenr);
        }
        let mut block = self.tree_block(bytenr)?;
        if shareable(tree) {
            self.unshare(&block, tree)?;
        } else if le64(&block, 88)? != tree {
            return Err("damaged btrfs: a tree block of another tree");
        }
        let new = self.take_block(tree)?;
        let level = block[100];
        put64(&mut block, 48, new);
        put64(&mut block, 80, self.txn.generation);
        put64(&mut block, 88, tree);
        // the mark of a block a balance wrote does not go on to its copy
        let flags = le64(&block, 56)? & !RELOC_FLAG;
        put64(&mut block, 56, flags);
        self.txn.dirty.insert(new, block);
        self.txn.events.push_back(Event { taken: false, bytenr, level, owner: tree });
        self.txn.events.push_back(Event { taken: true, bytenr: new, level, owner: tree });
        Ok(new)
    }

    /// Changes the items of the leaf where `key` belongs.
    pub(super) fn modify(&mut self, tree: u64, key: Key, change: impl FnOnce(&mut Items) -> Result<()>) -> Result<()> {
        let root = self.root_of(tree)?.bytenr;
        let mut at = self.cow(root, tree)?;
        self.set_root(tree, at);
        let mut path: Vec<(u64, usize)> = Vec::new();
        check_level(self.txn.dirty.get(&at).ok_or(BAD)?, None)?;
        loop {
            let block = self.txn.dirty.get(&at).ok_or(BAD)?;
            if block[100] == 0 {
                break;
            }
            let count = le32(block, 96)? as usize;
            let level = block[100];
            if count == 0 || HEADER + count.saturating_mul(33) > block.len() || path.len() > 8 {
                return Err(BAD);
            }
            let mut slot = 0;
            while slot + 1 < count && Key::read(block, HEADER + (slot + 1) * 33)? <= key {
                slot += 1;
            }
            let pointer = HEADER + slot * 33 + 17;
            let child = le64(block, pointer)?;
            let new = self.cow(child, tree)?;
            check_level(self.txn.dirty.get(&new).ok_or(BAD)?, Some(level))?;
            let generation = self.txn.generation;
            let block = self.txn.dirty.get_mut(&at).ok_or(BAD)?;
            put64(block, pointer, new);
            put64(block, pointer + 8, generation);
            path.push((at, slot));
            at = new;
        }
        let mut items = leaf_items(self.txn.dirty.get(&at).ok_or(BAD)?)?;
        change(&mut items)?;
        // the keys in the nodes above name the first item below them
        if let Some(&(first, _)) = items.first() {
            for &(node, slot) in path.iter().rev() {
                put_key(self.txn.dirty.get_mut(&node).ok_or(BAD)?, HEADER + slot * 33, first);
                if slot != 0 {
                    break;
                }
            }
        }
        self.store_leaf(tree, &path, at, items)
    }
}

pub(super) fn insert(items: &mut Items, key: Key, data: Vec<u8>) -> Result<()> {
    match items.binary_search_by(|(k, _)| k.cmp(&key)) {
        Ok(_) => Err("btrfs: an item is there already"),
        Err(at) => {
            items.insert(at, (key, data));
            Ok(())
        }
    }
}

pub(super) fn remove(items: &mut Items, key: Key) -> Result<Vec<u8>> {
    let at = items.binary_search_by(|(k, _)| k.cmp(&key)).map_err(|_| "btrfs: an item is missing")?;
    Ok(items.remove(at).1)
}

pub(super) fn item(items: &mut Items, key: Key) -> Result<&mut Vec<u8>> {
    let at = items.binary_search_by(|(k, _)| k.cmp(&key)).map_err(|_| "btrfs: an item is missing")?;
    Ok(&mut items[at].1)
}
