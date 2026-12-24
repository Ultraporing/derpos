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
use crate::fs::{DirEntry, FileSystem, Kind, Space};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

mod blocks;
mod check;
mod fs_impl;
mod io;
mod layout;
mod load;
mod mount;
mod names;
mod objects;
mod rename;
mod scrub;
mod tree;
mod txn;

pub use check::{check, label};
use layout::*;
pub use mount::set_label;
use mount::super_valid;
pub use mount::{format, mount};
use names::*;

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
    /// The running transaction wrote or removed a sensitive file: it erases what it frees (scrub.rs).
    secure: bool,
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

pub(super) fn bit_get(map: &[u8], b: u64) -> bool {
    map[(b >> 3) as usize] >> (b & 7) & 1 != 0
}

pub(super) fn bit_put(map: &mut [u8], b: u64, set: bool) {
    let mask = 1u8 << (b & 7);
    if set {
        map[(b >> 3) as usize] |= mask;
    } else {
        map[(b >> 3) as usize] &= !mask;
    }
}
