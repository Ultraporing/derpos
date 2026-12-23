//! ext4 write support: `write_file`, `mkdir`, `remove`.
//!
//! A writable mount requires a clean filesystem (a journal that needs recovery is
//! replayed first, see `ext4/journal`), and every operation runs like this:
//!
//! 1. The whole change is planned in memory (`Tx`). Any error, including a
//!    full disk, drops the plan: nothing has been written.
//! 2. New file content goes to blocks that are still free on disk.
//! 3. With a journal the metadata is logged, committed and then written to its
//!    place (`journaled.rs`). Without one the superblock loses its "cleanly
//!    unmounted" flag, the metadata is written and the flag comes back; a crash
//!    then needs e2fsck.
//!
//! After a failed write the mount refuses further changes.
//!
//! Blocks that nothing refers to yet (new directory and extent tree blocks) are
//! written together with the file content in step 2.
//!
//! Every structure's checksum is verified before it is modified. Features that
//! are not fully maintained make the writable mount (or the operation) fail.

mod blocks;
mod commit;
mod dirs;
mod extents;
mod fs_impl;
mod groups;
mod htree;
mod inodes;
mod journaled;
mod layout;
mod mount;
mod node;
mod ops;
mod positional;
mod rename;

use super::journal::Journal;
use super::{Ext4, TYPE_DIR, TYPE_FILE, TYPE_LINK, TYPE_MASK, rd16, rd32};
use crate::block::Result;
use crate::crc32c;
use crate::fs::{DirEntry, FileSystem};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use layout::*;
pub(super) use mount::mount;

/// A run of file blocks.
#[derive(Clone, Copy)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    unwritten: bool,
}

/// One directory record.
#[derive(Clone, Copy)]
struct Record {
    at: usize,
    length: usize,
    inode: u32,
    name_length: usize,
}

/// An inode record (all `inode_size` bytes of it).
struct Node {
    number: u32,
    raw: Vec<u8>,
}

/// A planned change. Nothing reaches the disk before `commit`.
struct Tx<'a> {
    /// New contents of metadata blocks.
    blocks: BTreeMap<u64, Vec<u8>>,
    /// Directory blocks among them, to order the writes.
    directories: BTreeSet<u64>,
    /// Newly allocated blocks among them, written before anything refers to them.
    fresh: BTreeSet<u64>,
    /// Blocks written last, one by one in this order (htree splits).
    ordered: Vec<u64>,
    /// File content for newly allocated blocks: (first block, bytes).
    data: Vec<(u64, &'a [u8])>,
    /// Single blocks rewritten whole (partly new content), at most two per positional write.
    owned: Vec<(u64, Vec<u8>)>,
    free_blocks: u64,
    free_inodes: u32,
    /// Removal writes the directory first, creation writes it last.
    unlink: bool,
}

struct Writer {
    ext: Ext4,
    superblock: [u8; 1024],
    compat: u32,
    ro_compat: u32,
    seed: u32,
    groups: u32,
    first_inode: u32,
    /// Sorted, disjoint (start, end) of blocks that are never file blocks.
    reserved_areas: Vec<(u64, u64)>,
    time: u32,
    failed: bool,
    /// None: a volume made without a journal.
    journal: Option<Journal>,
}

impl Writer {
    pub(super) fn metadata_csum(&self) -> bool {
        self.ro_compat & METADATA_CSUM != 0
    }

    pub(super) fn group_csum(&self) -> bool {
        self.ro_compat & (METADATA_CSUM | GDT_CSUM) != 0
    }

    pub(super) fn bs(&self) -> usize {
        self.ext.block_size
    }

    pub(super) fn wide(&self) -> bool {
        self.ext.descriptor_size >= 64
    }

    pub(super) fn new_tx<'a>(&self) -> Tx<'a> {
        let free = rd32(&self.superblock, 0x0C) as u64
            | if self.ext.incompat & super::IS_64BIT != 0 { (rd32(&self.superblock, 0x158) as u64) << 32 } else { 0 };
        Tx {
            blocks: BTreeMap::new(),
            directories: BTreeSet::new(),
            fresh: BTreeSet::new(),
            ordered: Vec::new(),
            data: Vec::new(),
            owned: Vec::new(),
            free_blocks: free,
            free_inodes: rd32(&self.superblock, 0x10),
            unlink: false,
        }
    }

    /// The planned (or current) content of a block.
    pub(super) fn get<'t>(&self, tx: &'t mut Tx, number: u64) -> Result<&'t mut Vec<u8>> {
        if !tx.blocks.contains_key(&number) {
            let data = self.ext.block(number)?;
            tx.blocks.insert(number, data);
        }
        tx.blocks.get_mut(&number).ok_or(DAMAGED)
    }

    /// Like `get`, without keeping an unchanged copy in the plan.
    pub(super) fn peek(&self, tx: &Tx, number: u64) -> Result<Vec<u8>> {
        match tx.blocks.get(&number) {
            Some(data) => Ok(data.clone()),
            None => self.ext.block(number),
        }
    }
}
