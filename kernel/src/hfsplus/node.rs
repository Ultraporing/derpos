//! A B-tree node in memory, the keys of the catalog and extents trees, and descending a tree.

use super::name;
use super::{BAD, Fork, Hfs, be16, be32};
use crate::block::Result;
use alloc::vec::Vec;
use core::cmp::Ordering;

pub const INDEX: i8 = 0;
pub const HEADER: i8 = 1;
pub const LEAF: i8 = -1;
pub const DESCRIPTOR: usize = 14;
/// Deeper trees than this do not fit on any volume.
const MAX_DEPTH: u16 = 16;

#[derive(Clone, Copy, PartialEq)]
pub enum Which {
    Catalog,
    Extents,
    Attributes,
}

/// An open tree: its file and what the header node says that stays during an operation.
#[derive(Clone)]
pub struct Tree {
    pub which: Which,
    pub fork: Fork,
    pub node_size: usize,
}

/// The fields of the header node that change.
#[derive(Clone, Copy)]
pub struct Head {
    pub depth: u16,
    pub root: u32,
    pub records: u32,
    pub first_leaf: u32,
    pub last_leaf: u32,
    pub total: u32,
    pub free: u32,
}

#[derive(Clone)]
pub struct Node {
    pub next: u32,
    pub previous: u32,
    pub kind: i8,
    pub height: u8,
    pub records: Vec<Vec<u8>>,
}

impl Node {
    pub fn new(kind: i8, height: u8, records: Vec<Vec<u8>>) -> Node {
        Node { next: 0, previous: 0, kind, height, records }
    }

    /// Every record lies between the descriptor and the offset table, in order.
    pub fn parse(bytes: &[u8]) -> Result<Node> {
        let size = bytes.len();
        let count = be16(bytes, 10)? as usize;
        let table = size.checked_sub(2 * (count + 1)).filter(|&t| t >= DESCRIPTOR).ok_or(BAD)?;
        let offset = |i: usize| be16(bytes, size - 2 * (i + 1)).map(usize::from);
        let mut records = Vec::with_capacity(count);
        let mut start = offset(0)?;
        if count > 0 && start < DESCRIPTOR {
            return Err(BAD);
        }
        for i in 0..count {
            let end = offset(i + 1)?;
            if end < start || end > table {
                return Err(BAD);
            }
            records.push(bytes[start..end].to_vec());
            start = end;
        }
        Ok(Node { next: be32(bytes, 0)?, previous: be32(bytes, 4)?, kind: bytes[8] as i8, height: bytes[9], records })
    }

    pub fn fits(&self, size: usize) -> bool {
        DESCRIPTOR + self.records.iter().map(|r| r.len() + 2).sum::<usize>() + 2 <= size
    }

    pub fn bytes(&self, size: usize) -> Result<Vec<u8>> {
        if !self.fits(size) {
            return Err(BAD);
        }
        let mut out = alloc::vec![0u8; size];
        out[0..4].copy_from_slice(&self.next.to_be_bytes());
        out[4..8].copy_from_slice(&self.previous.to_be_bytes());
        out[8] = self.kind as u8;
        out[9] = self.height;
        out[10..12].copy_from_slice(&(self.records.len() as u16).to_be_bytes());
        let mut at = DESCRIPTOR;
        for (i, record) in self.records.iter().enumerate() {
            out[size - 2 * (i + 1)..size - 2 * i].copy_from_slice(&(at as u16).to_be_bytes());
            out[at..at + record.len()].copy_from_slice(record);
            at += record.len();
        }
        let n = self.records.len();
        out[size - 2 * (n + 1)..size - 2 * n].copy_from_slice(&(at as u16).to_be_bytes());
        Ok(out)
    }
}

/// What a tree is searched for.
pub enum Key<'a> {
    Catalog(u32, &'a [u16]),
    /// (fork type: 0 data, 0xFF resource; file; first block of the fork the record maps)
    Extent(u8, u32, u32),
}

/// The name of a catalog key at the start of `record`.
pub fn key_name(record: &[u8]) -> Result<Vec<u16>> {
    let length = be16(record, 6)? as usize;
    if length > 255 {
        return Err(BAD);
    }
    (0..length).map(|i| be16(record, 8 + 2 * i)).collect()
}

/// Length of the key of a record, with its length field, rounded to even: the record's data starts there.
pub fn data_at(record: &[u8]) -> Result<usize> {
    Ok((2 + be16(record, 0)? as usize + 1) & !1)
}

/// The order of the record's key against `key`.
pub fn compare(record: &[u8], key: &Key, case_fold: bool) -> Result<Ordering> {
    Ok(match *key {
        Key::Catalog(parent, name) => {
            be32(record, 2)?.cmp(&parent).then(name::compare(case_fold, &key_name(record)?, name))
        }
        Key::Extent(fork_type, file, start) => {
            let kind = *record.get(2).ok_or(BAD)?;
            be32(record, 4)?.cmp(&file).then(kind.cmp(&fork_type)).then(be32(record, 8)?.cmp(&start))
        }
    })
}

/// The leaf a key belongs in and the way there: (index node, index of the child taken).
pub struct Place {
    pub path: Vec<(u32, usize)>,
    pub number: u32,
    pub node: Node,
    /// `Ok`: the record with this key; `Err`: where it would be inserted.
    pub at: core::result::Result<usize, usize>,
}

impl Hfs {
    pub(super) fn head(&self, tree: &Tree) -> Result<Head> {
        let mut b = [0u8; 40];
        self.read_fork(&tree.fork, 14, &mut b)?;
        Ok(Head {
            depth: be16(&b, 0)?,
            root: be32(&b, 2)?,
            records: be32(&b, 6)?,
            first_leaf: be32(&b, 10)?,
            last_leaf: be32(&b, 14)?,
            total: be32(&b, 22)?,
            free: be32(&b, 26)?,
        })
    }

    pub(super) fn open_tree(&self, which: Which, fork: Fork) -> Result<Tree> {
        let mut b = [0u8; 40];
        self.read_fork(&fork, 0, &mut b)?;
        let node_size = be16(&b, 14 + 18)? as usize;
        if b[8] as i8 != HEADER || !(512..=32768).contains(&node_size) || !node_size.is_power_of_two() {
            return Err(BAD);
        }
        Ok(Tree { which, fork, node_size })
    }

    /// How many nodes the tree file can really hold: the size on disk is not trusted alone. Bounds node numbers and
    /// walks along the leaves.
    pub(super) fn nodes(&self, tree: &Tree) -> u64 {
        let mapped = tree.fork.mapped().min(self.total_blocks) * self.block_size;
        tree.fork.size.min(mapped) / tree.node_size as u64
    }

    pub(super) fn load(&self, tree: &Tree, number: u32) -> Result<Node> {
        if u64::from(number) >= self.nodes(tree) {
            return Err(BAD);
        }
        Node::parse(&self.node(&tree.fork, number, tree.node_size)?)
    }

    /// Descends to the leaf of `key`. None: the tree is empty.
    pub(super) fn find(&self, tree: &Tree, key: &Key) -> Result<Option<Place>> {
        let head = self.head(tree)?;
        if head.root == 0 {
            return Ok(None);
        }
        if head.depth == 0 || head.depth > MAX_DEPTH {
            return Err(BAD);
        }
        let mut path = Vec::new();
        let mut number = head.root;
        for height in (1..=head.depth).rev() {
            let node = self.load(tree, number)?;
            if node.kind != if height == 1 { LEAF } else { INDEX } || u16::from(node.height) != height {
                return Err(BAD);
            }
            if height == 1 {
                let mut at = Err(node.records.len());
                for (i, record) in node.records.iter().enumerate() {
                    match compare(record, key, self.case_fold)? {
                        Ordering::Less => {}
                        Ordering::Equal => {
                            at = Ok(i);
                            break;
                        }
                        Ordering::Greater => {
                            at = Err(i);
                            break;
                        }
                    }
                }
                return Ok(Some(Place { path, number, node, at }));
            }
            // the last child whose first key is not past the wanted one
            let mut chosen = 0;
            for (i, record) in node.records.iter().enumerate() {
                if compare(record, key, self.case_fold)? == Ordering::Greater {
                    break;
                }
                chosen = i;
            }
            let record = node.records.get(chosen).ok_or(BAD)?;
            path.push((number, chosen));
            number = be32(record, data_at(record)?)?;
        }
        Err(BAD)
    }

    /// The record with exactly this key.
    pub(super) fn get(&self, tree: &Tree, key: &Key) -> Result<Option<Vec<u8>>> {
        Ok(match self.find(tree, key)? {
            Some(Place { mut node, at: Ok(i), .. }) => Some(node.records.swap_remove(i)),
            _ => None,
        })
    }
}
