//! B-trees and object maps (Apple File System Reference, "B-Trees", "Object Maps"). A tree is descended only towards
//! the records asked for; levels must fall by one at each step and the number of nodes per search is bounded, so a
//! tree built to loop or to fan out ends in an error.

use super::Container;
use super::format::{self, BAD, Header, le16, le32, le64};
use crate::block::Result;
use alloc::sync::Arc;
use core::cmp::Ordering;

const ROOT: u16 = 0x1;
const LEAF: u16 = 0x2;
const FIXED: u16 = 0x4;
const UNSUPPORTED: u16 = 0x8 | 0x10; // hashed (sealed volumes), no object header
const NODE_HEADER: usize = 56;
const INFO: usize = 40;
const MAX_LEVEL: u16 = 12;
const MAX_NODES: u32 = 1 << 18;

/// Where a tree starts and how its child pointers are to be read.
#[derive(Clone, Copy)]
pub struct Tree {
    pub root: u64,
    /// `root` and the pointers below it are block numbers (no map), or object ids resolved by this object map.
    pub map: Option<Omap>,
    pub subtype: u32,
}

/// An object map as of one transaction.
#[derive(Clone, Copy)]
pub struct Omap {
    pub root: u64,
    pub xid: u64,
}

struct Node {
    block: Arc<alloc::vec::Vec<u8>>,
    flags: u16,
    level: u16,
    count: usize,
    toc: usize,
    keys: usize,
    values_end: usize,
}

impl Node {
    fn parse(block: Arc<alloc::vec::Vec<u8>>) -> Result<Node> {
        let flags = le16(&block, 32)?;
        let level = le16(&block, 34)?;
        let count = le32(&block, 36)? as usize;
        let toc = NODE_HEADER + usize::from(le16(&block, 40)?);
        let keys = toc + usize::from(le16(&block, 42)?);
        let info = if flags & ROOT != 0 { INFO } else { 0 };
        let values_end = block.len().checked_sub(info).ok_or(BAD)?;
        let entry = if flags & FIXED != 0 { 4 } else { 8 };
        if flags & UNSUPPORTED != 0
            || level > MAX_LEVEL
            || (level == 0) != (flags & LEAF != 0)
            || keys > values_end
            || count > (keys - toc) / entry
        {
            return Err(BAD);
        }
        Ok(Node { block, flags, level, count, toc, keys, values_end })
    }

    fn key_and_value(&self, i: usize, sizes: (usize, usize)) -> Result<(&[u8], &[u8])> {
        let block: &[u8] = &self.block;
        let (key_at, key_len, value_back, value_len) = if self.flags & FIXED != 0 {
            let at = self.toc + 4 * i;
            let value = if self.level == 0 { sizes.1 } else { 8 };
            (le16(block, at)?, sizes.0, le16(block, at + 2)?, value)
        } else {
            let at = self.toc + 8 * i;
            (le16(block, at)?, usize::from(le16(block, at + 2)?), le16(block, at + 4)?, {
                usize::from(le16(block, at + 6)?)
            })
        };
        let key_start = self.keys + usize::from(key_at);
        let key = block.get(key_start..key_start + key_len).ok_or(BAD)?;
        let value_start = self.values_end.checked_sub(usize::from(value_back)).ok_or(BAD)?;
        if value_start < self.keys || value_start + value_len > self.values_end {
            return Err(BAD);
        }
        Ok((key, &block[value_start..value_start + value_len]))
    }
}

/// What a search looks for: where a key lies relative to the wanted records, and what to do with those.
pub struct Search<'a> {
    pub order: &'a dyn Fn(&[u8]) -> Result<Ordering>,
    /// `false` ends the search.
    pub visit: &'a mut dyn FnMut(&[u8], &[u8]) -> Result<bool>,
}

struct Walk {
    tree: Tree,
    sizes: (usize, usize),
    nodes: u32,
}

impl Container {
    /// Visits, in key order, every record of `tree` that `search.order` calls equal.
    pub fn search(&mut self, tree: Tree, search: &mut Search<'_>) -> Result<()> {
        let mut walk = Walk { tree, sizes: (0, 0), nodes: 0 };
        self.descend(&mut walk, tree.root, None, search).map(|_| ())
    }

    fn node(&mut self, tree: Tree, id: u64, root: bool) -> Result<Node> {
        let paddr = match tree.map {
            Some(map) => self.resolve(map, id)?,
            None => id,
        };
        let block = self.block(paddr)?;
        let header = Header::read(&block)?;
        let kind = if root { format::TYPE_BTREE } else { format::TYPE_BTREE_NODE };
        if header.oid != id || header.kind != kind || header.subtype != tree.subtype {
            return Err(BAD);
        }
        let node = Node::parse(block)?;
        if (node.flags & ROOT != 0) != root {
            return Err(BAD);
        }
        Ok(node)
    }

    /// `false`: the visitor has seen enough.
    fn descend(&mut self, walk: &mut Walk, id: u64, level: Option<u16>, search: &mut Search<'_>) -> Result<bool> {
        walk.nodes += 1;
        if walk.nodes > MAX_NODES {
            return Err(BAD);
        }
        let node = self.node(walk.tree, id, level.is_none())?;
        match level {
            Some(level) if node.level != level => return Err(BAD),
            Some(_) => {}
            None => {
                // the sizes of the fixed records, from the info at the end of the root
                let info = node.values_end;
                walk.sizes = (le32(&node.block, info + 8)? as usize, le32(&node.block, info + 12)? as usize);
            }
        }
        for i in 0..node.count {
            let (key, value) = node.key_and_value(i, walk.sizes)?;
            let order = (search.order)(key)?;
            if order == Ordering::Greater {
                break;
            }
            if node.level == 0 {
                if order == Ordering::Equal && !(search.visit)(key, value)? {
                    return Ok(false);
                }
                continue;
            }
            // this child ends where the next one begins: skip it if that is still before the wanted records
            if i + 1 < node.count && (search.order)(node.key_and_value(i + 1, walk.sizes)?.0)? == Ordering::Less {
                continue;
            }
            let child = le64(value, 0)?;
            if !self.descend(walk, child, Some(node.level - 1), search)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The block of a virtual object: its newest mapping that is not newer than the map's transaction.
    pub fn resolve(&mut self, map: Omap, oid: u64) -> Result<u64> {
        let tree = Tree { root: map.root, map: None, subtype: format::TYPE_OMAP };
        let mut best: Option<(u64, u32, u64)> = None;
        let order = |key: &[u8]| Ok(le64(key, 0)?.cmp(&oid));
        let mut visit = |key: &[u8], value: &[u8]| {
            let xid = le64(key, 8)?;
            if xid <= map.xid && best.is_none_or(|b| xid >= b.0) {
                best = Some((xid, le32(value, 0)?, le64(value, 8)?));
            }
            Ok(true)
        };
        self.search(tree, &mut Search { order: &order, visit: &mut visit })?;
        let (_, flags, paddr) = best.ok_or(BAD)?;
        match flags {
            f if f & 0x1 != 0 => Err(BAD), // deleted
            f if f & 0x4 != 0 => Err("encrypted APFS object: not supported"),
            f if f & 0x8 != 0 => Err(BAD), // no header: nothing here is stored so
            _ => Ok(paddr),
        }
    }

    /// The object map stored at `paddr`, as of transaction `xid`.
    pub fn omap(&mut self, paddr: u64, xid: u64) -> Result<Omap> {
        let block = self.block(paddr)?;
        let header = Header::read(&block)?;
        if header.kind != format::TYPE_OMAP || header.oid != paddr {
            return Err(BAD);
        }
        Ok(Omap { root: le64(&block, 48)?, xid })
    }
}
