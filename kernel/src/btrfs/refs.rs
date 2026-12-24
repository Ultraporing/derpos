//! Back references: who uses a tree block or a data extent. The extent item carries the total and as many
//! references as fit ("inline"), the rest follow it as items of their own. A reference names either a tree (and,
//! for data, the file and place) or, below a block that several trees share, that block.

use super::txn::{insert, item, remove};
use super::*;

pub(super) const EXTENT_TREE: u64 = 2;
pub(super) const EXTENT_ITEM: u8 = 168;
pub(super) const METADATA_ITEM: u8 = 169;
const TREE_BLOCK_REF: u8 = 176;
pub(super) const DATA_REF: u8 = 178;
const SHARED_BLOCK_REF: u8 = 182;
const SHARED_DATA_REF: u8 = 184;
/// Extent item flags: data, a tree block, and a block whose children are referenced through it.
pub(super) const DATA_FLAG: u64 = 1;
pub(super) const TREE_FLAG: u64 = 2;
pub(super) const FULL_BACKREF: u64 = 0x100;
const HEAD: usize = 24;

/// One user of an extent.
#[derive(Clone, Copy)]
pub(super) enum Ref {
    Tree(u64),
    /// The tree block that points at it.
    Parent(u64),
    Data {
        root: u64,
        ino: u64,
        offset: u64,
    },
    /// The leaf that holds the file extent item.
    SharedData(u64),
}

impl Ref {
    fn kind(self) -> u8 {
        match self {
            Ref::Tree(_) => TREE_BLOCK_REF,
            Ref::Parent(_) => SHARED_BLOCK_REF,
            Ref::Data { .. } => DATA_REF,
            Ref::SharedData(_) => SHARED_DATA_REF,
        }
    }

    fn of_data(self) -> bool {
        matches!(self, Ref::Data { .. } | Ref::SharedData(_))
    }

    /// Where the number of uses is, in an inline reference and in an item of its own; tree references have none.
    fn count_at(self) -> Option<(usize, usize)> {
        match self {
            Ref::Data { .. } => Some((25, 24)),
            Ref::SharedData(_) => Some((9, 0)),
            _ => None,
        }
    }

    /// The inline form, with one use.
    fn inline(self) -> Vec<u8> {
        let mut out = alloc::vec![self.kind()];
        match self {
            Ref::Tree(v) | Ref::Parent(v) | Ref::SharedData(v) => out.extend_from_slice(&v.to_le_bytes()),
            Ref::Data { root, ino, offset } => {
                for v in [root, ino, offset] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        if self.of_data() {
            out.extend_from_slice(&1u32.to_le_bytes());
        }
        out
    }

    /// The key offset and value of an item of its own.
    fn keyed(self) -> (u64, Vec<u8>) {
        match self {
            Ref::Tree(v) | Ref::Parent(v) => (v, Vec::new()),
            Ref::SharedData(v) => (v, 1u32.to_le_bytes().to_vec()),
            Ref::Data { root, ino, offset } => (data_hash(root, ino, offset), self.inline().split_off(1)),
        }
    }
}

/// The order Linux keeps data references in, and the key of an item of its own.
fn data_hash(root: u64, ino: u64, offset: u64) -> u64 {
    let high = crate::crc32c::update(!0, &root.to_le_bytes()) as u64;
    let low = crate::crc32c::update(!0, &ino.to_le_bytes());
    let low = crate::crc32c::update(low, &offset.to_le_bytes()) as u64;
    high << 31 ^ low
}

/// The inline reference at `at`: its type, length and what it is ordered by.
fn inline_at(extent: &[u8], at: usize) -> Result<(u8, usize, u64)> {
    let kind = *extent.get(at).ok_or(BAD)?;
    let size = match kind {
        TREE_BLOCK_REF | SHARED_BLOCK_REF => 9,
        DATA_REF => 29,
        SHARED_DATA_REF => 13,
        _ => return Err("btrfs: an extent has a kind of reference that is not understood"),
    };
    if at + size > extent.len() {
        return Err(BAD);
    }
    let order = match kind {
        DATA_REF => data_hash(le64(extent, at + 1)?, le64(extent, at + 9)?, le64(extent, at + 17)?),
        _ => le64(extent, at + 1)?,
    };
    Ok((kind, size, order))
}

/// Raises or lowers a count in place; `true` if it came to nothing.
fn count(data: &mut [u8], at: usize, more: bool) -> Result<bool> {
    let count = le32(data, at)?;
    let count = if more { count.checked_add(1) } else { count.checked_sub(1) }.ok_or(BAD)?;
    data.get_mut(at..at + 4).ok_or(BAD)?.copy_from_slice(&count.to_le_bytes());
    Ok(count == 0)
}

/// Does the item of its own (key offset, value) stand for this reference?
fn names(what: Ref, key: u64, value: &[u8]) -> Result<bool> {
    Ok(match what {
        Ref::Tree(v) | Ref::Parent(v) | Ref::SharedData(v) => key == v,
        Ref::Data { root, ino, offset } => {
            le64(value, 0)? == root && le64(value, 8)? == ino && le64(value, 16)? == offset
        }
    })
}

/// What to do with the references inside the extent item.
enum Edit {
    None,
    /// Raise or lower the count of the one at this place; an emptied one goes.
    Count(usize, usize),
    Remove(usize, usize),
    Insert(usize),
}

impl Btrfs {
    /// The extent item of an extent: how many references it has, and its flags.
    pub(super) fn extent_refs(&mut self, key: Key) -> Result<(u64, u64)> {
        let tree = self.root_of(EXTENT_TREE)?;
        let (_, extent) = self.search(tree, key, key)?.pop().ok_or("damaged btrfs: an extent without record")?;
        Ok((le64(&extent, 0)?, le64(&extent, 16)?))
    }

    /// Adds or takes away one use of the extent at `key`; returns the uses left altogether. An extent that is left
    /// without any loses its item; its space and checksums are the caller's to free.
    pub(super) fn change_ref(&mut self, key: Key, what: Ref, more: bool) -> Result<u64> {
        const MISSING: &str = "damaged btrfs: an extent lacks a reference";
        let tree = self.root_of(EXTENT_TREE)?;
        let (_, extent) = self.search(tree, key, key)?.pop().ok_or("damaged btrfs: an extent without record")?;
        let flags = le64(&extent, 16)?;
        if extent.len() < HEAD || flags & (DATA_FLAG | TREE_FLAG) != if what.of_data() { DATA_FLAG } else { TREE_FLAG }
        {
            return Err("damaged btrfs: an extent of the wrong kind");
        }
        let total = le64(&extent, 0)?;
        let total = if more { total.checked_add(1) } else { total.checked_sub(1) }.ok_or(BAD)?;

        // the reference within the item, and where a new one would go
        let (new_kind, new_order) = (what.kind(), inline_at(&what.inline(), 0)?.2);
        let (mut at, mut found, mut before) = (HEAD, None, None);
        while at < extent.len() {
            let (kind, size, order) = inline_at(&extent, at)?;
            let same = kind == new_kind && names_inline(what, &extent[at..at + size])?;
            if same {
                found = Some((at, size));
                break;
            }
            if before.is_none() && (kind > new_kind || kind == new_kind && order < new_order) {
                before = Some(at);
            }
            at += size;
        }

        let edit = match found {
            Some((at, size)) => match what.count_at() {
                Some((inline, _)) => Edit::Count(at + inline, at),
                None if more => return Err("damaged btrfs: a reference twice"),
                None => Edit::Remove(at, size),
            },
            None => {
                if self.change_keyed_ref(key.object, what, more)? {
                    Edit::None
                } else if !more {
                    return Err(MISSING);
                } else {
                    let most = (self.node_size - HEADER) / 16 - 25;
                    let outside = !self.keyed_refs(key.object, TREE_BLOCK_REF, SHARED_DATA_REF)?.is_empty();
                    if !outside && extent.len() + what.inline().len() <= most {
                        Edit::Insert(before.unwrap_or(extent.len()))
                    } else {
                        self.add_keyed_ref(key.object, what)?;
                        Edit::None
                    }
                }
            }
        };

        self.modify(EXTENT_TREE, key, |items| {
            if total == 0 {
                return remove(items, key).map(|_| ());
            }
            let data = item(items, key)?;
            data.get_mut(0..8).ok_or(BAD)?.copy_from_slice(&total.to_le_bytes());
            match edit {
                Edit::None => {}
                Edit::Count(field, at) => {
                    if count(data, field, more)? {
                        let size = what.inline().len();
                        data.drain(at..at + size);
                    }
                }
                Edit::Remove(at, size) => {
                    data.drain(at..at + size);
                }
                Edit::Insert(at) => {
                    data.splice(at..at, what.inline());
                }
            }
            Ok(())
        })?;
        Ok(total)
    }

    fn keyed_refs(&mut self, bytenr: u64, low: u8, high: u8) -> Result<Vec<(Key, Vec<u8>)>> {
        let tree = self.root_of(EXTENT_TREE)?;
        self.search(tree, Key::new(bytenr, low, 0), Key::new(bytenr, high, u64::MAX))
    }

    /// Changes a reference kept as an item of its own; `false` if there is none.
    fn change_keyed_ref(&mut self, bytenr: u64, what: Ref, more: bool) -> Result<bool> {
        let mut found = None;
        for (key, value) in self.keyed_refs(bytenr, what.kind(), what.kind())? {
            if names(what, key.offset, &value)? {
                found = Some(key);
                break;
            }
        }
        let Some(found) = found else { return Ok(false) };
        if what.count_at().is_none() && more {
            return Err("damaged btrfs: a reference twice");
        }
        self.modify(EXTENT_TREE, found, |items| {
            let gone = match what.count_at() {
                Some((_, at)) => count(item(items, found)?, at, more)?,
                None => true,
            };
            if gone {
                remove(items, found)?;
            }
            Ok(())
        })?;
        Ok(true)
    }

    fn add_keyed_ref(&mut self, bytenr: u64, what: Ref) -> Result<()> {
        let (mut offset, value) = what.keyed();
        // data references whose hashes collide take the next free offset
        let taken = self.keyed_refs(bytenr, what.kind(), what.kind())?;
        while taken.iter().any(|(key, _)| key.offset == offset) {
            offset = offset.checked_add(1).ok_or(BAD)?;
        }
        let key = Key::new(bytenr, what.kind(), offset);
        self.modify(EXTENT_TREE, key, |items| insert(items, key, value))
    }
}

/// Does the inline reference (type byte first, of the same kind) stand for this one?
fn names_inline(what: Ref, inline: &[u8]) -> Result<bool> {
    match what {
        Ref::Data { .. } => names(what, 0, inline.get(1..).ok_or(BAD)?),
        _ => names(what, le64(inline, 1)?, &[]),
    }
}
