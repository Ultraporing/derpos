//! Changing a B-tree: inserting and removing records with node splits, empty nodes unlinked and freed, the root
//! growing and collapsing. Nodes are not rebalanced: TN1150 sets no minimum fill. All writes go to the
//! transaction (txn.rs).

use super::node::{INDEX, Key, LEAF, Node, Tree, Which, data_at};
use super::{BAD, Hfs, be16, be32};
use crate::block::Result;
use alloc::vec::Vec;

fn key_of<'a>(tree: &Tree, record: &'a [u8], name: &'a [u16]) -> Result<Key<'a>> {
    Ok(match tree.which {
        Which::Catalog => Key::Catalog(be32(record, 2)?, name),
        Which::Extents => Key::Extent(*record.get(2).ok_or(BAD)?, be32(record, 4)?, be32(record, 8)?),
        Which::Attributes => return Err(BAD),
    })
}

/// The index record that leads to `child`, whose first record is `first`.
fn pointer(first: &[u8], child: u32) -> Result<Vec<u8>> {
    let mut out = first.get(..data_at(first)?).ok_or(BAD)?.to_vec();
    // the pad byte of an odd key is not part of the key
    let length = 2 + be16(first, 0)? as usize;
    out[length..].fill(0);
    out.extend_from_slice(&child.to_be_bytes());
    Ok(out)
}

impl Hfs {
    fn save(&mut self, tree: &Tree, number: u32, node: &Node) -> Result<()> {
        let bytes = node.bytes(tree.node_size)?;
        self.write_fork(&tree.fork, u64::from(number) * tree.node_size as u64, &bytes)
    }

    /// Writes header node fields: depth, root, records, first and last leaf, total and free nodes.
    pub(super) fn set_head(&mut self, tree: &Tree, at: u64, value: u32) -> Result<()> {
        self.write_fork(&tree.fork, 14 + at, &value.to_be_bytes())
    }

    fn set_depth(&mut self, tree: &Tree, depth: u16, root: u32) -> Result<()> {
        self.write_fork(&tree.fork, 14, &depth.to_be_bytes())?;
        self.set_head(tree, 2, root)
    }

    fn count_records(&mut self, tree: &Tree, change: i64) -> Result<()> {
        let records = u32::try_from(i64::from(self.head(tree)?.records) + change).map_err(|_| BAD)?;
        self.set_head(tree, 6, records)
    }

    /// Inserts a record (key and data). Fails if the key is there.
    pub(super) fn insert(&mut self, tree: &mut Tree, record: Vec<u8>) -> Result<()> {
        self.reserve(tree)?;
        let name = if tree.which == Which::Catalog { super::node::key_name(&record)? } else { Vec::new() };
        let place = self.find(tree, &key_of(tree, &record, &name)?)?;
        let Some(mut place) = place else {
            let root = self.take_node(tree)?;
            self.save(tree, root, &Node::new(LEAF, 1, alloc::vec![record]))?;
            self.set_depth(tree, 1, root)?;
            self.set_head(tree, 10, root)?;
            self.set_head(tree, 14, root)?;
            return self.count_records(tree, 1);
        };
        let Err(at) = place.at else { return Err("HFS+: that name already exists") };
        place.node.records.insert(at, record);
        self.count_records(tree, 1)?;
        self.store(tree, place.path, place.number, place.node)
    }

    /// Removes the record with this key.
    pub(super) fn delete(&mut self, tree: &mut Tree, key: &Key) -> Result<()> {
        // A split is possible (a shorter first key higher up can be a longer one) but rare: a full volume must still
        // allow removing, so only take_node fails if a node is really needed and there is none.
        self.try_reserve(tree);
        let mut place = self.find(tree, key)?.ok_or(BAD)?;
        let Ok(at) = place.at else { return Err(BAD) };
        place.node.records.remove(at);
        self.count_records(tree, -1)?;
        self.store(tree, place.path, place.number, place.node)
    }

    /// Replaces the record with this key; the new one carries the same key and is as long, so nothing splits and no
    /// space is needed.
    pub(super) fn replace(&mut self, tree: &mut Tree, key: &Key, record: Vec<u8>) -> Result<()> {
        let mut place = self.find(tree, key)?.ok_or(BAD)?;
        let Ok(at) = place.at else { return Err(BAD) };
        if place.node.records[at].len() != record.len() {
            return Err(BAD);
        }
        place.node.records[at] = record;
        self.store(tree, place.path, place.number, place.node)
    }

    /// Writes a changed node and carries what follows from it up to the root.
    fn store(&mut self, tree: &Tree, mut path: Vec<(u32, usize)>, mut number: u32, mut node: Node) -> Result<()> {
        loop {
            if node.records.is_empty() {
                self.unlink(tree, number, &node)?;
                self.free_node(tree, number)?;
                let Some((parent, child)) = path.pop() else {
                    self.set_depth(tree, 0, 0)?;
                    return Ok(());
                };
                node = self.load(tree, parent)?;
                if node.kind != INDEX || child >= node.records.len() {
                    return Err(BAD);
                }
                node.records.remove(child);
                number = parent;
            } else if !node.fits(tree.node_size) {
                let right = self.split(tree, number, &mut node)?;
                let left_pointer = pointer(&node.records[0], number)?;
                let right_pointer = pointer(&right.1.records[0], right.0)?;
                let Some((parent, child)) = path.pop() else {
                    let root = self.take_node(tree)?;
                    let height = node.height.checked_add(1).ok_or(BAD)?;
                    let top = Node::new(INDEX, height, alloc::vec![left_pointer, right_pointer]);
                    self.save(tree, root, &top)?;
                    return self.set_depth(tree, u16::from(height), root);
                };
                node = self.load(tree, parent)?;
                if node.kind != INDEX || child >= node.records.len() {
                    return Err(BAD);
                }
                node.records[child] = left_pointer;
                node.records.insert(child + 1, right_pointer);
                number = parent;
            } else {
                self.save(tree, number, &node)?;
                let Some(&(parent, child)) = path.last() else { break };
                let mut above = self.load(tree, parent)?;
                let new = pointer(&node.records[0], number)?;
                if above.kind != INDEX || child >= above.records.len() {
                    return Err(BAD);
                }
                if above.records[child] == new {
                    return Ok(());
                }
                above.records[child] = new;
                path.pop();
                (number, node) = (parent, above);
            }
        }
        self.collapse(tree)
    }

    /// A root that only leads to one child gives way to it.
    fn collapse(&mut self, tree: &Tree) -> Result<()> {
        for _ in 0..16 {
            let head = self.head(tree)?;
            if head.depth <= 1 {
                return Ok(());
            }
            let root = self.load(tree, head.root)?;
            if root.kind != INDEX || root.records.len() != 1 {
                return Ok(());
            }
            let child = be32(&root.records[0], data_at(&root.records[0])?)?;
            self.free_node(tree, head.root)?;
            self.set_depth(tree, head.depth - 1, child)?;
        }
        Err(BAD)
    }

    /// Moves the upper half of a node that is too full into a new right neighbour.
    fn split(&mut self, tree: &Tree, number: u32, node: &mut Node) -> Result<(u32, Node)> {
        let total: usize = node.records.iter().map(|r| r.len() + 2).sum();
        let (mut at, mut left) = (0, 0);
        while at + 1 < node.records.len() && left + node.records[at].len() + 2 <= total / 2 {
            left += node.records[at].len() + 2;
            at += 1;
        }
        let at = at.max(1);
        let new = self.take_node(tree)?;
        let mut right = Node::new(node.kind, node.height, node.records.split_off(at));
        (right.previous, right.next) = (number, node.next);
        node.next = new;
        if !node.fits(tree.node_size) || !right.fits(tree.node_size) {
            return Err(BAD);
        }
        if right.next != 0 {
            let mut after = self.load(tree, right.next)?;
            after.previous = new;
            self.save(tree, right.next, &after)?;
        } else if node.kind == LEAF {
            self.set_head(tree, 14, new)?;
        }
        self.save(tree, number, node)?;
        self.save(tree, new, &right)?;
        Ok((new, right))
    }

    /// Takes a node out of the chain of its level.
    fn unlink(&mut self, tree: &Tree, number: u32, node: &Node) -> Result<()> {
        if node.next == number || node.previous == number {
            return Err(BAD);
        }
        if node.previous != 0 {
            let mut before = self.load(tree, node.previous)?;
            before.next = node.next;
            self.save(tree, node.previous, &before)?;
        } else if node.kind == LEAF {
            self.set_head(tree, 10, node.next)?;
        }
        if node.next != 0 {
            let mut after = self.load(tree, node.next)?;
            after.previous = node.previous;
            self.save(tree, node.next, &after)?;
        } else if node.kind == LEAF {
            self.set_head(tree, 14, node.previous)?;
        }
        Ok(())
    }
}
