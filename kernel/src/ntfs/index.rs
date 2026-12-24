//! Changing a directory index, a B+tree whose root lives in the directory's file record. A new entry goes into the
//! leaf where its name sorts; a full node is split, its middle entry moves up, and a full root moves its entries down
//! into a new block. A removed entry of an inner node is replaced by the largest one below it; a node left without
//! keys is merged with a neighbour (or shares its entries), and a root with a single child takes its entries back if
//! they fit. New blocks come from the $I30 bitmap; if none is free, $INDEX_ALLOCATION (and the bitmap) grow, or are
//! created for a directory that still had only a root.
//!
//! Everything is computed in memory first (several changes can be made to one `Tree`); `emit` returns the writes in a
//! safe order and nothing touches the disk before the caller starts writing them. Entries that change their block are
//! written where they go before anything lets go of them: a merged node goes into a block nothing on disk points to.

mod balance;
mod build;

use super::*;
use alloc::collections::BTreeMap;
use build::{alloc_attr, bitmap_attr, root_attr};
use core::cmp::Ordering;

const BAD: &str = "damaged NTFS directory index";

/// The first entry of an INDX block starts this far after the node header (at 0x18), so that it follows the update sequence array.
fn first_entry(block_size: usize) -> usize {
    align8(0x28 + 2 * (block_size / 512 + 1)) - 0x18
}

/// The child pointer of an entry.
fn child_of(e: &[u8]) -> Option<u64> {
    (e[12] & 1 != 0).then(|| u64::from_le_bytes(e[e.len() - 8..].try_into().unwrap_or([0; 8])))
}

/// The entry with its child pointer set (added if it had none).
fn with_child(e: &[u8], vcn: u64) -> Vec<u8> {
    let mut v = e.to_vec();
    if v[12] & 1 == 0 {
        v.extend_from_slice(&[0; 8]);
        v[12] |= 1;
        let length = v.len() as u16;
        v[8..10].copy_from_slice(&length.to_le_bytes());
    }
    let n = v.len();
    v[n - 8..].copy_from_slice(&vcn.to_le_bytes());
    v
}

/// The entry as `child` says: with that child pointer, or none.
fn repointed(e: &[u8], child: Option<u64>) -> Vec<u8> {
    match child {
        Some(vcn) => with_child(e, vcn),
        None => {
            let mut v = e.to_vec();
            if v[12] & 1 != 0 {
                v.truncate(v.len() - 8);
                v[12] &= !1;
                let length = v.len() as u16;
                v[8..10].copy_from_slice(&length.to_le_bytes());
            }
            v
        }
    }
}

/// The last entry of a node: no key, optionally a pointer to the subtree of the largest keys.
fn end_entry(child: Option<u64>) -> Vec<u8> {
    let mut v = alloc::vec![0; 16];
    v[8] = 16;
    v[12] = 2;
    repointed(&v, child)
}

fn total(entries: &[Vec<u8>]) -> usize {
    entries.iter().map(|e| e.len()).sum()
}

/// The entries of an index node (`node` starts at the node header), the last one is the end entry.
fn parse_entries(node: &[u8]) -> Result<Vec<Vec<u8>>> {
    let (first, end) = (le(node, 0, 4)? as usize, le(node, 4, 4)? as usize);
    if first < 16 || end > node.len() || first > end {
        return Err(BAD);
    }
    let (mut out, mut at) = (Vec::new(), first);
    loop {
        let header = get(&node[..end], at, 16)?;
        let (len, flags) = (le(header, 8, 2)? as usize, header[12]);
        if len < 16 || len % 8 != 0 || (flags & 1 != 0 && len < 24) {
            return Err(BAD);
        }
        out.push(get(&node[..end], at, len)?.to_vec());
        if flags & 2 != 0 {
            return Ok(out);
        }
        at += len;
    }
}

fn entry_name(e: &[u8]) -> Result<Vec<u16>> {
    let key = get(e, 16, le(e, 10, 2)? as usize)?;
    Ok(get(key, 0x42, le(key, 0x40, 1)? as usize * 2)?
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

/// An INDX block as it will be.
#[derive(Clone)]
struct Node {
    buffer: Vec<u8>, // the block as it was, with the update sequence applied; empty for a new one
    entries: Vec<Vec<u8>>,
    depth: u32,
}

/// One node on the way from the root down.
struct Level {
    block: Option<u64>, // INDX block number; None for the root
    node: Node,
    at: usize, // the entry the way goes through
    changed: bool,
}

/// The blocks of the index allocation, as they are while the change is planned.
struct Space {
    block_size: u64,
    unit: u64,
    runs: Vec<Run>,
    blocks: u64,
    used: Vec<u8>, // the $I30 bitmap
    resident: bool,
    dirty: bool,    // the bitmap changed
    extended: bool, // the allocation grew
    avoid: Vec<(u64, u64)>,
    freed: Vec<u64>,      // blocks given up by this plan; the disk may still point to them
    updates: Vec<Update>, // changes of the volume's cluster bitmap
}

impl Space {
    fn vcn(&self, block: u64) -> u64 {
        block * self.block_size / self.unit
    }

    fn marked(&self, block: u64) -> bool {
        self.used.get(block as usize / 8).is_some_and(|b| b >> (block % 8) & 1 != 0)
    }
}

/// A directory's index while it is changed.
pub(super) struct Tree<'a> {
    fs: &'a Ntfs,
    directory: u64,
    record: Vec<u8>,
    upcase: &'a [u16],
    root_attr: Vec<u8>,
    root: Vec<Vec<u8>>,
    root_changed: bool,
    root_capacity: usize,
    alloc: Option<Attr>,
    bitmap: Option<Attr>,
    space: Space,
    blocks: BTreeMap<u64, Node>, // changed and new blocks
    gainers: Vec<u64>,           // blocks changed in place that must be written before their parents
    gave: Option<u64>,           // the leaf whose entry moved up in place of the removed one
}

impl<'a> Tree<'a> {
    /// The index of `directory`; `avoid` lists clusters that are taken already.
    pub(super) fn open(
        fs: &'a Ntfs,
        directory: u64,
        record: &[u8],
        upcase: &'a [u16],
        avoid: &[(u64, u64)],
    ) -> Result<Tree<'a>> {
        let root = find_in_record(record, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(BAD)?;
        let value = get(root, le(root, 0x14, 2)? as usize, le(root, 0x10, 4)? as usize)?;
        if le(value, 0, 4)? != 0x30 || le(value, 4, 4)? != 1 {
            return Err("NTFS: unusual directory index (collation rule)");
        }
        let block_size = le(value, 8, 4)?;
        if !(512..=65536).contains(&block_size) || !block_size.is_power_of_two() || le(value, 16, 4)? != 0x10 {
            return Err(BAD);
        }
        let unit = if block_size >= fs.cluster { fs.cluster } else { 512 };
        let alloc = fs.attr(directory, AT_INDEX_ALLOC, "$I30")?;
        let bitmap = fs.attr(directory, AT_BITMAP, "$I30")?;
        let mut space = Space {
            block_size,
            unit,
            runs: Vec::new(),
            blocks: 0,
            used: alloc::vec![0; 8],
            resident: true,
            dirty: false,
            extended: false,
            avoid: avoid.to_vec(),
            freed: Vec::new(),
            updates: Vec::new(),
        };
        match (&alloc, &bitmap) {
            (Some(a), Some(b)) => {
                if a.resident
                    || a.flags != 0
                    || a.size > 64 << 20
                    || a.size % block_size != 0
                    || b.size > 1 << 16
                    // whole clusters: more than the data, if clusters are larger than blocks
                    || a.runs.iter().try_fold(0u64, |n, r| n.checked_add(r.len)).is_none_or(|n| {
                        n.checked_mul(fs.cluster).is_none_or(|bytes| bytes < a.size)
                    })
                    || a.runs.iter().any(|r| r.lcn == SPARSE)
                {
                    return Err("NTFS: unusual directory index allocation");
                }
                space.runs = a.runs.clone();
                space.blocks = a.size / block_size;
                space.resident = b.resident;
                space.used = alloc::vec![0; b.size as usize];
                fs.read_attr(b, 0, &mut space.used)?;
            }
            (None, None) => {}
            _ => return Err(BAD),
        }
        let entries = parse_entries(value.get(16..).ok_or(BAD)?)?;
        let free = (le(record, 0x1C, 4)? as usize).saturating_sub(le(record, 0x18, 4)? as usize);
        Ok(Tree {
            fs,
            directory,
            record: record.to_vec(),
            upcase,
            root_attr: root.to_vec(),
            root_capacity: total(&entries) + free,
            root: entries,
            root_changed: false,
            alloc,
            bitmap,
            space,
            blocks: BTreeMap::new(),
            gainers: Vec::new(),
            gave: None,
        })
    }

    fn capacity(&self) -> usize {
        let size = self.space.block_size as usize;
        size.saturating_sub(0x18 + first_entry(size))
    }

    /// The block a child pointer leads to, as planned so far.
    fn load(&self, vcn: u64, depth: u32) -> Result<(u64, Node)> {
        let s = &self.space;
        if depth > MAX_DEPTH {
            return Err(BAD);
        }
        let offset = vcn
            .checked_mul(s.unit)
            .filter(|o| o % s.block_size == 0 && o.saturating_add(s.block_size) <= s.blocks * s.block_size)
            .ok_or(BAD)?;
        let number = offset / s.block_size;
        if !s.marked(number) {
            return Err(BAD);
        }
        if let Some(node) = self.blocks.get(&number) {
            return Ok((number, Node { depth, ..node.clone() }));
        }
        let mut buffer = alloc::vec![0; s.block_size as usize];
        self.fs.read_attr(self.alloc.as_ref().ok_or(BAD)?, offset, &mut buffer)?;
        if le(&buffer, 0x10, 8)? != vcn {
            return Err(BAD);
        }
        fixup(&mut buffer, b"INDX")?;
        let entries = parse_entries(&buffer[0x18..])?;
        Ok((number, Node { buffer, entries, depth }))
    }

    fn root_level(&self) -> Level {
        let node = Node { buffer: Vec::new(), entries: self.root.clone(), depth: 0 };
        Level { block: None, node, at: 0, changed: false }
    }

    /// The child of the last level's entry `at` as the next level. A block already on the way is a loop.
    fn descend(&self, path: &mut Vec<Level>) -> Result<bool> {
        let level = path.last().ok_or(BAD)?;
        let Some(vcn) = child_of(&level.node.entries[level.at]) else { return Ok(false) };
        let (number, node) = self.load(vcn, path.len() as u32)?;
        if path.iter().any(|l| l.block == Some(number)) {
            return Err(BAD);
        }
        path.push(Level { block: Some(number), node, at: 0, changed: false });
        Ok(true)
    }

    /// Plans the insertion of `entry` (a leaf entry for the file called `name`).
    pub(super) fn insert(&mut self, name: &[u16], entry: Vec<u8>) -> Result<()> {
        let mut path = alloc::vec![self.root_level()];
        loop {
            let level = path.last_mut().ok_or(BAD)?;
            let mut at = level.node.entries.len() - 1;
            for (i, e) in level.node.entries.iter().enumerate() {
                if e[12] & 2 != 0 {
                    break;
                }
                match collate(name, &entry_name(e)?, self.upcase) {
                    Ordering::Equal => return Err("file exists"),
                    Ordering::Less => {
                        at = i;
                        break;
                    }
                    Ordering::Greater => {}
                }
            }
            level.at = at;
            if !self.descend(&mut path)? {
                break;
            }
        }
        let level = path.last_mut().ok_or(BAD)?;
        level.node.entries.insert(level.at, entry);
        level.changed = true;
        self.rebalance(path)
    }

    /// The clusters the planned writes take.
    pub(super) fn taken(&self) -> &[(u64, u64)] {
        &self.space.avoid
    }

    /// The writes: clusters, new blocks, the blocks that gain entries in place (the deepest first), the directory
    /// record, then the other changed blocks from the top down.
    pub(super) fn emit(&mut self) -> Result<Vec<Update>> {
        let s = &self.space;
        let block_size = s.block_size;
        let mut updates: Vec<Update> = s
            .updates
            .iter()
            .map(|u| Update { runs: u.runs.clone(), offset: u.offset, data: u.data.clone(), protect: false })
            .collect();
        let rank = |number: u64, node: &Node| match () {
            () if node.buffer.is_empty() => (0, 0),
            () if self.gainers.contains(&number) => (1, u32::MAX - node.depth),
            () => (2, node.depth),
        };
        let mut order: Vec<(&u64, &Node)> = self.blocks.iter().collect();
        order.sort_by_key(|&(&number, node)| rank(number, node));
        let mut old = Vec::new();
        for (&number, node) in order {
            let children = node.entries.iter().any(|e| child_of(e).is_some());
            let previous = (!node.buffer.is_empty()).then_some(&node.buffer[..]);
            let data = self.fs.build_block(previous, block_size as usize, s.vcn(number), &node.entries, children)?;
            let update = Update { runs: s.runs.clone(), offset: number * block_size, data, protect: false };
            if rank(number, node).0 < 2 { updates.push(update) } else { old.push(update) }
        }
        // new blocks are marked before something points to them, freed ones only after nothing does
        let mut marked = s.used.clone();
        for &n in &s.freed {
            *marked.get_mut(n as usize / 8).ok_or(BAD)? |= 1 << (n % 8);
        }
        let in_record = self.root_changed || s.extended || (s.dirty && s.resident);
        let record = |fs: &Ntfs, bits: &[u8]| -> Result<Update> {
            let root = root_attr(&self.root_attr, &self.root)?;
            let alloc = s.extended.then(|| alloc_attr(&s.runs, s.blocks, block_size, fs.cluster));
            let bitmap = (s.dirty && s.resident).then(|| bitmap_attr(bits));
            let data = fs.rebuild_record(&self.record, root, alloc, bitmap)?;
            Ok(fs.record_update(self.directory, data))
        };
        if in_record {
            updates.push(record(self.fs, &marked)?);
        }
        if s.dirty && !s.resident {
            let bitmap = self.bitmap.as_ref().ok_or(BAD)?;
            let last = s.used.len().saturating_sub(1);
            updates.push(bit_update(bitmap, &marked, 0, last));
            updates.extend(old);
            updates.push(bit_update(bitmap, &s.used, 0, last));
            return Ok(updates);
        }
        updates.extend(old);
        if s.dirty && s.resident && !s.freed.is_empty() {
            updates.push(record(self.fs, &s.used)?);
        }
        Ok(updates)
    }
}
