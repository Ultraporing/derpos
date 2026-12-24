//! Which nodes of a tree are in use (the map record of the header node and the map nodes after it), and making a
//! tree file longer when it runs out of free nodes.

use super::node::{DESCRIPTOR, Node, Tree, Which};
use super::{BAD, Fork, Hfs, be16, be32};
use crate::block::Result;
use alloc::vec::Vec;

const MAP: i8 = 2;
/// Map nodes of one tree: enough for any volume, an end for a chain that runs in a circle.
const MAX_MAPS: usize = 4096;

/// A piece of the node map: where its bytes lie in the tree file and the node it belongs to.
struct Map {
    node: u32,
    offset: u64,
    length: usize,
}

impl Hfs {
    fn maps(&self, tree: &Tree) -> Result<Vec<Map>> {
        let size = tree.node_size;
        let mut out = Vec::new();
        let mut number = 0;
        loop {
            let bytes = self.node(&tree.fork, number, size)?;
            let (kind, record) = if number == 0 { (1, 2) } else { (MAP, 0) };
            let offset = |i: usize| be16(&bytes, size - 2 * (i + 1)).map(usize::from);
            let (start, end) = (offset(record)?, offset(record + 1)?);
            if bytes[8] as i8 != kind || start < DESCRIPTOR || end <= start || end > size - 2 * (record + 2) {
                return Err(BAD);
            }
            out.push(Map { node: number, offset: number as u64 * size as u64 + start as u64, length: end - start });
            number = be32(&bytes, 0)?;
            if number == 0 {
                return Ok(out);
            }
            if out.len() >= MAX_MAPS || u64::from(number) >= tree.fork.size / size as u64 {
                return Err(BAD);
            }
        }
    }

    /// Sets or clears the bit of a node; it must have had the other value.
    fn mark_node(&mut self, tree: &Tree, number: u32, used: bool) -> Result<()> {
        let mut first = 0u64;
        for map in self.maps(tree)? {
            let bits = map.length as u64 * 8;
            if u64::from(number) < first + bits {
                let bit = u64::from(number) - first;
                let mut byte = [0u8];
                self.read_fork(&tree.fork, map.offset + bit / 8, &mut byte)?;
                let mask = 0x80u8 >> (bit % 8);
                if (byte[0] & mask != 0) == used {
                    return Err("damaged HFS+: B-tree node map");
                }
                byte[0] ^= mask;
                return self.write_fork(&tree.fork, map.offset + bit / 8, &byte);
            }
            first += bits;
        }
        Err(BAD)
    }

    fn set_free(&mut self, tree: &Tree, change: i64) -> Result<()> {
        let free = u32::try_from(i64::from(self.head(tree)?.free) + change).map_err(|_| BAD)?;
        self.set_head(tree, 26, free)
    }

    /// A free node, marked used. `reserve` has made sure there are some.
    pub(super) fn take_node(&mut self, tree: &Tree) -> Result<u32> {
        let total = self.head(tree)?.total;
        let mut first = 0u64;
        for map in self.maps(tree)? {
            let mut bytes = alloc::vec![0u8; map.length];
            self.read_fork(&tree.fork, map.offset, &mut bytes)?;
            if let Some(i) = bytes.iter().position(|&b| b != 0xFF) {
                let number = first + i as u64 * 8 + u64::from(bytes[i].leading_ones());
                // node 0 is the header: a map that says it is free is damaged
                if number != 0 && number < u64::from(total) {
                    let number = number as u32;
                    self.mark_node(tree, number, true)?;
                    self.set_free(tree, -1)?;
                    return Ok(number);
                }
            }
            first += map.length as u64 * 8;
        }
        Err("no space left on the HFS+ volume (no free B-tree node)")
    }

    /// Frees a node and erases it (fsck reports unused nodes that are not).
    pub(super) fn free_node(&mut self, tree: &Tree, number: u32) -> Result<()> {
        if number == 0 {
            return Err(BAD);
        }
        let zeros = alloc::vec![0u8; tree.node_size];
        self.write_fork(&tree.fork, u64::from(number) * tree.node_size as u64, &zeros)?;
        self.mark_node(tree, number, false)?;
        self.set_free(tree, 1)
    }

    /// Makes sure one operation on the tree cannot run out of nodes half way: a split at every level, a new root and
    /// a second split where a longer key moves up.
    pub(super) fn reserve(&mut self, tree: &mut Tree) -> Result<()> {
        let head = self.head(tree)?;
        if u64::from(head.total) > tree.fork.size / tree.node_size as u64 || head.free > head.total {
            return Err(BAD);
        }
        let wanted = 2 * u32::from(head.depth.min(16)) + 2;
        if head.free < wanted { self.grow(tree, wanted - head.free) } else { Ok(()) }
    }

    /// `reserve` for an operation that may well do without: a tree that cannot grow is left exactly as it was.
    pub(super) fn try_reserve(&mut self, tree: &mut Tree) {
        let saved = (self.overlay.clone(), self.snapshot(), tree.fork.clone());
        if self.reserve(tree).is_err() {
            let (overlay, snapshot, fork) = saved;
            self.overlay = overlay;
            self.restore(snapshot);
            tree.fork = fork;
        }
    }

    fn grow(&mut self, tree: &mut Tree, at_least: u32) -> Result<()> {
        let at = match tree.which {
            Which::Catalog => 272,
            Which::Extents => 192,
            Which::Attributes => return Err(BAD),
        };
        let size = tree.node_size as u64;
        let head = self.head(tree)?;
        if u64::from(head.total) * size != tree.fork.size {
            return Err("damaged HFS+: B-tree size");
        }
        let clump = u64::from(be32(&self.header, at + 8)?);
        let unit = size.max(self.block_size);
        // room for a map node besides what is wanted; a big clump only where the volume has plenty of room
        let wanted = (u64::from(at_least) + 1) * size;
        let generous = wanted.max(clump.min(self.free_blocks()? / 16 * self.block_size)).min(64 << 20);
        let bytes = generous.div_ceil(unit) * unit;
        self.extend_special(tree, at, bytes / self.block_size)?;
        let total = u32::try_from((tree.fork.size) / size).map_err(|_| BAD)?;
        let mut added = total - head.total;
        self.set_head(tree, 22, total)?;
        let mut capacity: u64 = self.maps(tree)?.iter().map(|m| m.length as u64 * 8).sum();
        // nodes the map does not reach get a map node each stretch: the first new one, which marks itself
        let mut next = head.total;
        while capacity < u64::from(total) {
            let maps = self.maps(tree)?;
            let last = maps.last().ok_or(BAD)?.node;
            let number = next.max(u32::try_from(capacity).map_err(|_| BAD)?);
            if number >= total || maps.len() >= MAX_MAPS {
                return Err(BAD);
            }
            let record = alloc::vec![0u8; tree.node_size - 20];
            let node = Node::new(MAP, 0, alloc::vec![record]);
            let offset = u64::from(number) * size;
            self.write_fork(&tree.fork, offset, &node.bytes(tree.node_size)?)?;
            self.write_fork(&tree.fork, u64::from(last) * size, &number.to_be_bytes())?;
            capacity += (size - 20) * 8;
            self.mark_node(tree, number, true)?;
            added -= 1;
            next = number + 1;
        }
        self.set_free(tree, i64::from(added))
    }

    /// Appends `blocks` blocks to the file of a tree, in the eight extents the volume header holds.
    fn extend_special(&mut self, tree: &mut Tree, at: usize, blocks: u64) -> Result<()> {
        if tree.fork.mapped() != tree.fork.blocks || be32(&self.header, at + 12)? as u64 != tree.fork.blocks {
            return Err("damaged HFS+: B-tree file");
        }
        let header_fork = Fork::read(&self.header, at)?;
        if header_fork.blocks != header_fork.mapped() {
            return Err("HFS+: the B-tree is too fragmented to grow");
        }
        let after = header_fork.extents.last().map_or(0, |e| e.0.saturating_add(e.1));
        let new = self.allocate(blocks, after)?;
        let mut extents = header_fork.extents.clone();
        for &(start, count) in &new {
            match extents.last_mut() {
                Some(last) if last.0.checked_add(last.1) == Some(start) => {
                    last.1 = last.1.checked_add(count).ok_or(BAD)?;
                }
                _ => extents.push((start, count)),
            }
        }
        if extents.len() > 8 {
            return Err("HFS+: the B-tree is too fragmented to grow");
        }
        // the blocks are free so far, so they can be cleared at once
        for &(start, count) in &new {
            self.zero_blocks(start, count)?;
            // from now on part of the file system: never given away or back
            self.reserved.push((u64::from(start), u64::from(start) + u64::from(count)));
        }
        let size = tree.fork.size.checked_add(blocks * self.block_size).ok_or(BAD)?;
        let fork = Fork { size, blocks: tree.fork.blocks + blocks, extents };
        fork.write(&mut self.header[at..at + 80]);
        tree.fork = fork;
        if tree.which == Which::Catalog {
            self.catalog = tree.fork.clone();
        }
        Ok(())
    }
}
