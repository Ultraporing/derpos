//! One change of the volume. Metadata writes are collected in memory and reach the disk only when the whole
//! operation is planned, so a refused or failing one changes nothing. While the collected sectors are written, the
//! volume header says "not unmounted". A journaled volume gets them into its journal first, so a crash leaves the
//! old or the new state; without a journal fsck.hfsplus (or macOS) checks the volume after a crash.

use super::{BAD, Fork, Hfs, be32};
use crate::block::Result;
use alloc::vec::Vec;

pub(super) const UNMOUNTED: u32 = 0x100;
const WRITE_COUNT: usize = 68;
/// Seconds from 1904 (the epoch of HFS+) to 1970.
const EPOCH: u64 = 2_082_844_800;

/// What an operation changes in memory besides the collected sectors, to go back to.
pub(super) struct Snapshot {
    header: Vec<u8>,
    catalog: Fork,
    reserved: usize,
}

pub(super) fn now() -> u32 {
    (crate::clock::unix_time() + EPOCH).min(u64::from(u32::MAX)) as u32
}

impl Hfs {
    /// Changes bytes of a metadata file in the transaction.
    pub(super) fn write_fork(&mut self, fork: &Fork, mut offset: u64, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let (at, run) = self.locate(fork, offset)?;
            let here = run.min(data.len() as u64) as usize;
            self.write_overlay(at, &data[..here])?;
            data = &data[here..];
            offset += here as u64;
        }
        Ok(())
    }

    fn write_overlay(&mut self, mut offset: u64, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let (sector, skip) = (offset / 512, (offset % 512) as usize);
            let here = (512 - skip).min(data.len());
            if !self.overlay.contains_key(&sector) {
                let mut bytes = alloc::vec![0u8; 512];
                self.volume.read(sector, &mut bytes)?;
                self.overlay.insert(sector, bytes);
            }
            self.overlay.get_mut(&sector).ok_or(BAD)?[skip..skip + here].copy_from_slice(&data[..here]);
            data = &data[here..];
            offset += here as u64;
        }
        Ok(())
    }

    /// Runs one operation. `plan` returns the extents that become free.
    pub(super) fn change(&mut self, plan: impl FnOnce(&mut Hfs) -> Result<Vec<(u32, u32)>>) -> Result<()> {
        if !self.writable {
            return Err("read-only filesystem");
        }
        if self.failed {
            return Err("HFS+: an earlier write failed; check the volume with fsck.hfsplus or macOS");
        }
        let before = self.snapshot();
        let header = before.header.clone();
        let planned = plan(self).and_then(|freed| self.release(&freed)).and_then(|()| self.journal_fits());
        let done = match planned {
            Ok(()) => self.commit(header).inspect_err(|_| self.failed = true),
            Err(e) => Err(e),
        };
        self.overlay.clear();
        if done.is_err() {
            self.restore(before);
        }
        done
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot { header: self.header.clone(), catalog: self.catalog.clone(), reserved: self.reserved.len() }
    }

    pub(super) fn restore(&mut self, to: Snapshot) {
        (self.header, self.catalog) = (to.header, to.catalog);
        self.reserved.truncate(to.reserved);
    }

    fn put_header(&self, header: &[u8], lba: u64) -> Result<()> {
        self.volume.write(lba, header)
    }

    fn commit(&mut self, mut dirty: Vec<u8>) -> Result<()> {
        let attributes = be32(&dirty, 4)? & !UNMOUNTED;
        dirty[4..8].copy_from_slice(&attributes.to_be_bytes());
        self.put_header(&dirty, 2)?;
        self.volume.flush()?;
        let count = be32(&self.header, WRITE_COUNT)?.wrapping_add(1);
        self.header[WRITE_COUNT..WRITE_COUNT + 4].copy_from_slice(&count.to_be_bytes());
        self.header[8..12].copy_from_slice(b"DrOS"); // last mounted version
        self.header[20..24].copy_from_slice(&now().to_be_bytes());
        let attributes = be32(&self.header, 4)? | UNMOUNTED;
        self.header[4..8].copy_from_slice(&attributes.to_be_bytes());
        let overlay = core::mem::take(&mut self.overlay);
        if self.journal.is_some() {
            // the headers belong to the transaction: counts and trees change together
            let header = self.header.clone();
            let second = (self.volume.sectors - 2) * 512;
            self.overlay = overlay;
            self.write_overlay(1024, &header)?;
            self.write_overlay(second, &header)?;
            let mut sectors = core::mem::take(&mut self.overlay);
            self.journal_write(&sectors)?;
            // the headers go last: once one says "unmounted", everything else is in place
            sectors.retain(|&sector, _| sector != 2 && sector != second / 512);
            self.write_sectors(&sectors)?;
            self.volume.flush()?;
            self.put_header(&header, 2)?;
            self.put_header(&header, second / 512)?;
            self.volume.flush()?;
            return self.journal_done();
        }
        self.write_sectors(&overlay)?;
        self.volume.flush()?;
        self.put_header(&self.header, 2)?;
        self.put_header(&self.header, self.volume.sectors - 2)?;
        self.volume.flush()
    }
}
