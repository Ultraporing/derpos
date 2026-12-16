//! exFAT, after Microsoft's specification. Read-only unless asked.
//!
//! The volume is marked dirty while an operation is changing it. If one fails
//! half way, the mark stays and further writes are refused.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

mod bitmap;
mod dir;
mod entryset;
mod fat;
mod format;
mod fs_impl;
mod mount;
mod read;
mod write;

use format::*;
pub use mount::mount;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const MAX_DIR: u64 = 32 * 1024 * 1024;
const MAX_BITMAP: u64 = 32 * 1024 * 1024;
const END_OF_CHAIN: u32 = 0xFFFF_FFFF;

const BITMAP: u8 = 0x81;
const UPCASE: u8 = 0x82;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
const VENDOR_ALLOCATION: u8 = 0xE1;

const READ_ONLY: u16 = 0x01;
const DIRECTORY: u16 = 0x10;
const ARCHIVE: u16 = 0x20;

const ALLOCATION_POSSIBLE: u8 = 0x01;
const NO_FAT_CHAIN: u8 = 0x02;

const VOLUME_DIRTY: u16 = 0x02;
const CLEAR_TO_ZERO: u16 = 0x08;

/// Counts the writes of every instance (another mount of the same volume too): whatever was remembered before one
/// is stale. All writes go through `put`, which counts.
static VOLUME_WRITES: AtomicU64 = AtomicU64::new(0);

/// The file `read_at` read last and how far its chain was followed. Reading a file in pieces goes on from there
/// instead of looking it up again and walking the chain from its start.
struct Last {
    path: String,
    stream: Stream,
    /// Cluster number `index` of the file is `cluster`.
    index: u64,
    cluster: u32,
    /// `VOLUME_WRITES` when this was looked up.
    writes: u64,
}

/// A file or directory: what its stream extension entry says.
#[derive(Clone, Copy)]
struct Stream {
    first: u32,
    length: u64,
    valid: u64,
    contiguous: bool,
}

struct Entry {
    name: Vec<u16>,
    attributes: u16,
    stream: Stream,
    /// Index of the primary entry in its directory.
    slot: usize,
    /// Entries in the set, including the primary.
    count: usize,
    vendor_allocation: bool,
}

/// A directory held in memory.
struct Dir {
    data: Vec<u8>,
    clusters: Vec<u32>,
    contiguous: bool,
    /// Where this directory's own entry set is; None for the root.
    owner: Option<Owner>,
}

/// Location of an entry set on disk.
struct Owner {
    parent_clusters: Vec<u32>,
    slot: usize,
    set: Vec<u8>,
}

/// A place for a new entry set, possibly after growing the directory.
struct Space {
    slot: usize,
    grow: usize,
}

struct ExFat {
    volume: Volume,
    writable: bool,
    failed: bool,
    dirty: bool,
    /// All in 512-byte sectors, relative to the volume.
    fat_start: u64,
    heap_start: u64,
    cluster_sectors: u32,
    clusters: u32,
    root: u32,
    upcase: Vec<u16>,
    /// Only loaded for writable mounts.
    bitmap: Vec<u8>,
    bitmap_clusters: Vec<u32>,
    /// Clusters of the bitmap, up-case table and root: never freed.
    system: Vec<u32>,
    free: u32,
    fat_cache: Option<(u64, [u8; 512])>,
    last: Option<Last>,
}
