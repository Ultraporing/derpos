//! A disk of the guest: a read-only backing (a partition or an image file) with the guest's changes in memory, lost
//! when the guest ends. Nothing here can write the backing. Uses nothing of the kernel, so `derptool` tests it.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const SECTOR: usize = 512;
/// Changes are kept in pieces of this size.
pub const CHUNK: usize = 4096;
/// Sectors read from the backing in one call at most.
const RUN: usize = 128;

/// Where the guest's disks come from.
pub trait Backing {
    /// Fills `out` (whole sectors) from disk `disk`, starting at `sector`; false if that failed.
    fn read(&mut self, disk: usize, sector: u64, out: &mut [u8]) -> bool;
}

pub struct Overlay {
    disk: usize,
    sectors: u64,
    chunks: BTreeMap<u64, Vec<u8>>,
    /// Pieces that may be kept: the memory the changes may take.
    limit: usize,
}

impl Overlay {
    pub fn new(disk: usize, sectors: u64, limit_bytes: usize) -> Overlay {
        Overlay { disk, sectors, chunks: BTreeMap::new(), limit: limit_bytes / CHUNK }
    }

    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// Is `bytes` (whole sectors) from `sector` on inside the disk?
    pub fn inside(&self, sector: u64, bytes: usize) -> bool {
        bytes % SECTOR == 0 && sector.checked_add((bytes / SECTOR) as u64).is_some_and(|end| end <= self.sectors)
    }

    pub fn read(&self, backing: &mut dyn Backing, sector: u64, out: &mut [u8]) -> bool {
        if !self.inside(sector, out.len()) {
            return false;
        }
        const PER: u64 = (CHUNK / SECTOR) as u64;
        let count = out.len() / SECTOR;
        let mut at = 0;
        while at < count {
            let here = sector + at as u64;
            if let Some(chunk) = self.chunks.get(&(here / PER)) {
                let skip = (here % PER) as usize * SECTOR;
                let take = (CHUNK - skip).min((count - at) * SECTOR);
                out[at * SECTOR..][..take].copy_from_slice(&chunk[skip..skip + take]);
                at += take / SECTOR;
                continue;
            }
            // unchanged sectors up to the next changed piece are read in one go
            let next = self.chunks.range(here / PER..).next().map_or(u64::MAX, |(&c, _)| c * PER);
            let run = (next - here).min((count - at).min(RUN) as u64) as usize;
            if !backing.read(self.disk, here, &mut out[at * SECTOR..][..run * SECTOR]) {
                return false;
            }
            at += run;
        }
        true
    }

    /// Keeps `data` in memory; false if it lies outside the disk, the memory for changes is used up or the backing
    /// cannot be read for a piece that is only partly written.
    pub fn write(&mut self, backing: &mut dyn Backing, sector: u64, data: &[u8]) -> bool {
        if !self.inside(sector, data.len()) {
            return false;
        }
        const PER: u64 = (CHUNK / SECTOR) as u64;
        let mut done = 0;
        while done < data.len() {
            let here = sector + (done / SECTOR) as u64;
            let (key, skip) = (here / PER, (here % PER) as usize * SECTOR);
            let take = (CHUNK - skip).min(data.len() - done);
            if !self.chunks.contains_key(&key) {
                let mut chunk = Vec::new();
                if self.chunks.len() >= self.limit || chunk.try_reserve_exact(CHUNK).is_err() {
                    return false;
                }
                chunk.resize(CHUNK, 0);
                // the last piece of a disk may be short
                let held = ((self.sectors - key * PER).min(PER) as usize) * SECTOR;
                if take < held && !backing.read(self.disk, key * PER, &mut chunk[..held]) {
                    return false;
                }
                self.chunks.insert(key, chunk);
            }
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk[skip..skip + take].copy_from_slice(&data[done..done + take]);
            }
            done += take;
        }
        true
    }
}
