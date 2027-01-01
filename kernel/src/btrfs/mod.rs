//! btrfs. Offsets follow the kernel.org btrfs on-disk format
//! documentation. One device, profiles single, DUP and RAID1 (one copy is
//! read); subvolumes show up as folders; files stored plain or
//! compressed (zlib, LZO, zstd; inline, regular and preallocated extents). Checksums are not
//! verified, the log tree is not replayed. Every on-disk value is untrusted.

use crate::block::Result;
mod chunk;
mod commit;
mod content;
mod data;
mod extents;
mod file;
mod freespace;
mod mount;
mod namespace;
mod refs;
mod share;
mod split;
mod tree;
pub mod trim;
mod txn;
mod write;

pub use mount::mount;

use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const BAD: &str = "damaged btrfs filesystem";
const SUPER_OFFSET: u64 = 0x10000;
const HEADER: usize = 101;

const INODE_ITEM: u8 = 1;
const DIR_INDEX: u8 = 96;
const EXTENT_DATA: u8 = 108;
const ROOT_ITEM: u8 = 132;
const DIR_ITEM: u8 = 84;
const CHUNK_ITEM: u8 = 228;
const ROOT_REF: u8 = 156;
const CHUNK_TREE: u64 = 3;
/// What a snapshot shows where its source had a nested subvolume: an empty folder with this number and no inode
/// item, as Linux has it. It takes no files and can be removed.
const STUB_INO: u64 = 2;

// block group types
const UNSUPPORTED_PROFILES: u64 = 0x8 | 0x40 | 0x80 | 0x100; // RAID0, RAID10, RAID5, RAID6
// incompat flags: RAID56, ZONED, EXTENT_TREE_V2 are not supported
const UNSUPPORTED_INCOMPAT: u64 = 0x80 | 0x1000 | 0x2000;

fn le16(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(at..at + 2).ok_or(BAD)?.try_into().unwrap()))
}
fn le32(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap()))
}
fn le64(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(b.get(at..at + 8).ok_or(BAD)?.try_into().unwrap()))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    object: u64,
    kind: u8,
    offset: u64,
}

impl Key {
    fn read(b: &[u8], at: usize) -> Result<Key> {
        Ok(Key { object: le64(b, at)?, kind: *b.get(at + 8).ok_or(BAD)?, offset: le64(b, at + 9)? })
    }
    const fn new(object: u64, kind: u8, offset: u64) -> Key {
        Key { object, kind, offset }
    }
}

#[derive(Clone, Copy)]
struct Chunk {
    start: u64,
    length: u64,
    physical: u64,
    /// The second copy (DUP metadata).
    mirror: Option<u64>,
}

#[derive(Clone, Copy)]
struct Tree {
    id: u64,
    bytenr: u64,
}

struct Btrfs {
    volume: Volume,
    node_size: usize,
    checksums: bool, // crc32c; other kinds are not verified
    chunks: Vec<Chunk>,
    root_tree: Tree,
    chunk_tree: Tree,
    default_subvolume: u64,
    trees: Vec<Tree>,
    writable: bool,
    txn: Transaction,
    /// The file read last: a file read in pieces is looked up once. Forgotten when a transaction begins and after
    /// any write to the volume (`Volume::writes`, kept with it).
    last: Option<(String, extents::Layout, u64)>,
}

/// The change being made; it exists in memory only until `commit`.
#[derive(Clone, Default)]
struct Transaction {
    superblock: Vec<u8>,
    generation: u64,
    /// New tree blocks by logical address.
    dirty: BTreeMap<u64, Vec<u8>>,
    events: VecDeque<txn::Event>,
    /// Unused metadata space (start, end).
    free: Vec<(u64, u64)>,
    /// Unused data space (start, end).
    data_free: Vec<(u64, u64)>,
    /// Unused space of the chunk tree (start, end).
    system_free: Vec<(u64, u64)>,
    /// Metadata space that must be left over after this change.
    reserve: u64,
    /// Block groups: start, end, bytes taken (or freed) and not yet recorded.
    groups: Vec<(u64, u64, i64)>,
    /// Bytes each tree grew or shrank by, not yet in its root item.
    sizes: BTreeMap<u64, i64>,
    /// Bytes the whole volume grew or shrank by, for the superblock.
    grown: i64,
}

/// A file or folder: the tree (subvolume) it lives in and its inode number.
#[derive(Clone, Copy)]
struct Node {
    tree: u64,
    ino: u64,
}

struct Inode {
    mode: u32,
    size: u64,
}
