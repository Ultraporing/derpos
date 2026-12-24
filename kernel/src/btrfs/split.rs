//! Changing the shape of a tree: a block that overflows is split (up to a new root), an emptied one is dropped.

use super::txn::{Event, Items, fill_leaf, put_key, put64};
use super::*;

const POINTER: usize = 33;

/// A node entry: first key and address of a child, and the generation that wrote it.
#[derive(Clone, Copy)]
struct Pointer {
    key: Key,
    child: u64,
    generation: u64,
}

fn pointers(block: &[u8]) -> Result<Vec<Pointer>> {
    let count = le32(block, 96)? as usize;
    if HEADER + count.saturating_mul(POINTER) > block.len() {
        return Err(BAD);
    }
    (0..count)
        .map(|i| {
            let at = HEADER + i * POINTER;
            Ok(Pointer { key: Key::read(block, at)?, child: le64(block, at + 17)?, generation: le64(block, at + 25)? })
        })
        .collect()
}

fn fill_node(block: &mut [u8], list: &[Pointer]) {
    block[HEADER..].fill(0);
    for (i, p) in list.iter().enumerate() {
        let at = HEADER + i * POINTER;
        put_key(block, at, p.key);
        put64(block, at + 17, p.child);
        put64(block, at + 25, p.generation);
    }
    block[96..100].copy_from_slice(&(list.len() as u32).to_le_bytes());
}

/// Cuts a leaf that is too big into pieces of about half its size.
fn cut(mut items: Items, room: usize, out: &mut Vec<Items>) -> Result<()> {
    let size = |(_, data): &(Key, Vec<u8>)| 25 + data.len();
    let total: usize = items.iter().map(size).sum();
    if total <= room {
        out.push(items);
        return Ok(());
    }
    if items.len() < 2 {
        return Err("btrfs: an item does not fit into a leaf");
    }
    let mut before = 0;
    let middle = items.iter().position(|i| {
        before += size(i);
        before > total / 2
    });
    let rest = items.split_off(middle.unwrap_or(1).clamp(1, items.len() - 1));
    cut(items, room, out)?;
    cut(rest, room, out)
}

impl Btrfs {
    /// A new, empty block of the same tree as `like`.
    fn sibling(&mut self, like: u64, level: u8) -> Result<u64> {
        let mut block = self.txn.dirty.get(&like).ok_or(BAD)?.clone();
        let owner = le64(&block, 88)?;
        let new = self.take_block(owner)?;
        put64(&mut block, 48, new);
        block[100] = level;
        block[96..100].fill(0);
        block[HEADER..].fill(0);
        self.txn.dirty.insert(new, block);
        self.txn.events.push_back(Event { taken: true, bytenr: new, level, owner });
        Ok(new)
    }

    /// Writes the items of the leaf `at` back; `path` leads to it: (node, slot) from the root down.
    pub(super) fn store_leaf(&mut self, tree: u64, path: &[(u64, usize)], at: u64, items: Items) -> Result<()> {
        if items.is_empty() && !path.is_empty() {
            return self.drop_block(tree, path, at);
        }
        let mut pieces = Vec::new();
        cut(items, self.node_size - HEADER, &mut pieces)?;
        let mut added = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            let block = if i == 0 { at } else { self.sibling(at, 0)? };
            fill_leaf(self.txn.dirty.get_mut(&block).ok_or(BAD)?, piece)?;
            if let Some(&(key, _)) = piece.first() {
                added.push(Pointer { key, child: block, generation: self.txn.generation });
            }
        }
        self.link(tree, path, added)
    }

    /// The children `added` take the place of the one at the end of `path`.
    fn link(&mut self, tree: u64, path: &[(u64, usize)], added: Vec<Pointer>) -> Result<()> {
        let Some((&(node, slot), above)) = path.split_last() else {
            // the root itself was split: a new root above the pieces
            if added.len() < 2 {
                return Ok(());
            }
            let old = added[0].child;
            let level = self.txn.dirty.get(&old).ok_or(BAD)?[100];
            let root = self.sibling(old, level.checked_add(1).filter(|&l| l < 8).ok_or(BAD)?)?;
            fill_node(self.txn.dirty.get_mut(&root).ok_or(BAD)?, &added);
            self.set_root(tree, root);
            return Ok(());
        };
        if added.is_empty() {
            return Ok(());
        }
        let mut list = pointers(self.txn.dirty.get(&node).ok_or(BAD)?)?;
        if slot >= list.len() {
            return Err(BAD);
        }
        list.splice(slot..=slot, added);
        self.store_node(tree, above, node, list)
    }

    fn store_node(&mut self, tree: u64, path: &[(u64, usize)], at: u64, list: Vec<Pointer>) -> Result<()> {
        let room = (self.node_size - HEADER) / POINTER;
        let level = self.txn.dirty.get(&at).ok_or(BAD)?[100];
        let pieces: Vec<&[Pointer]> = if list.len() <= room {
            alloc::vec![&list[..]]
        } else {
            let (left, right) = list.split_at(list.len() / 2);
            alloc::vec![left, right]
        };
        let mut added = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            let block = if i == 0 { at } else { self.sibling(at, level)? };
            fill_node(self.txn.dirty.get_mut(&block).ok_or(BAD)?, piece);
            added.push(Pointer { key: piece.first().ok_or(BAD)?.key, child: block, generation: self.txn.generation });
        }
        self.link(tree, path, added)
    }

    fn drop_block(&mut self, tree: u64, path: &[(u64, usize)], at: u64) -> Result<()> {
        let block = self.txn.dirty.remove(&at).ok_or(BAD)?;
        self.txn.events.push_back(Event { taken: false, bytenr: at, level: block[100], owner: tree });
        let (&(node, slot), above) = path.split_last().ok_or("btrfs: a tree would lose its root")?;
        let mut list = pointers(self.txn.dirty.get(&node).ok_or(BAD)?)?;
        if slot >= list.len() {
            return Err(BAD);
        }
        list.remove(slot);
        if list.is_empty() {
            if above.is_empty() {
                // the root would have no children left: an empty leaf takes its place
                let leaf = self.sibling(node, 0)?;
                let block = self.txn.dirty.remove(&node).ok_or(BAD)?;
                self.txn.events.push_back(Event { taken: false, bytenr: node, level: block[100], owner: tree });
                self.set_root(tree, leaf);
                return Ok(());
            }
            return self.drop_block(tree, above, node);
        }
        self.store_node(tree, above, node, list)
    }
}
