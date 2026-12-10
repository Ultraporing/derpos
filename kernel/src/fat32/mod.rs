//! FAT32 with long names (VFAT). Read-only unless asked.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
mod dir;
mod extent;
mod fat;
mod file;
mod fs_impl;
mod name;
mod rename;
pub use extent::contiguous_file;

use name::*;

/// Counts the writes into every FAT32 table (`fat_set`); a walk cursor taken before a write is not used.
static FAT_WRITES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const READ_ONLY: u8 = 0x01;
const VOLUME_LABEL: u8 = 0x08;
const DIRECTORY: u8 = 0x10;
const ARCHIVE: u8 = 0x20;
const LONG_NAME: u8 = 0x0F;

struct Fat32 {
    volume: Volume,
    writable: bool,
    info_invalidated: bool,
    spc: u32,
    fat_start: u64,
    fat_sectors: u64,
    fats: u64,
    data_start: u64,
    clusters: u32,
    root: u32,
    info_sector: u64,
    /// The last `walk`: first cluster, links followed, cluster reached. Reading a file in pieces goes on from there
    /// instead of from the start of the chain. The last number is `FAT_WRITES` then: a change of any table by any
    /// instance (another mount of the same volume too) makes it stale.
    cursor: core::cell::Cell<(u32, u64, u32, u64)>,
}

struct Entry {
    name: String,
    attr: u8,
    cluster: u32,
    size: u32,
    dir: u32, // directory holding the entry; 0 for the root itself
    index: u32,
    first_index: u32,
}

fn rd16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr16(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}

/// Ok(None) means "this is not FAT32".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    Ok(open(volume, writable)?.map(|fat| Box::new(fat) as Box<dyn FileSystem>))
}

fn open(volume: &Volume, writable: bool) -> Result<Option<Fat32>> {
    let mut s = [0u8; 512];
    volume.read(0, &mut s)?;
    let (spc, reserved, fats) = (s[13] as u32, rd16(&s, 14) as u64, s[16] as u64);
    let (total, fat_sectors) = (rd32(&s, 32) as u64, rd32(&s, 36) as u64);
    if s[510..] != [0x55, 0xAA]
        || rd16(&s, 11) != 512
        || !spc.is_power_of_two()
        || reserved == 0
        || fats == 0
        || fats > 2
        || rd16(&s, 17) != 0
        || rd16(&s, 22) != 0
        || fat_sectors == 0
        || total > volume.sectors
    {
        return Ok(None);
    }
    let data_start = reserved + fats * fat_sectors;
    if total <= data_start {
        return Err("damaged FAT32 volume");
    }
    let clusters = ((total - data_start) / spc as u64).min(fat_sectors * 128 - 2) as u32;
    let info = rd16(&s, 48) as u64;
    let mut fat = Fat32 {
        volume: volume.clone(),
        writable: false,
        info_invalidated: false,
        spc,
        fat_start: reserved,
        fat_sectors,
        fats,
        data_start,
        clusters,
        root: rd32(&s, 44),
        info_sector: if info < reserved { info } else { 0 },
        cursor: core::cell::Cell::new((0, 0, 0, 0)),
    };
    if !fat.valid(fat.root) {
        return Err("damaged FAT32 volume");
    }
    if writable {
        if rd16(&s, 40) & 0x80 != 0 {
            return Err("FAT mirroring is off: mount read-only");
        }
        if rd32(&fat.sector(reserved)?, 4) & 0x0C00_0000 != 0x0C00_0000 {
            return Err("volume is marked dirty: check it first, or mount read-only");
        }
        fat.writable = true;
    }
    Ok(Some(fat))
}
