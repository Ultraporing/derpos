//! A disk in memory, cheap to copy (4 KiB pages, shared until written). It can record the writes and flushes made to
//! it, and it stops a driver that reads without end.

use crate::block::Result;
use std::collections::BTreeMap;
use std::sync::Arc;

/// What a driver did to the disk, in order.
pub enum Event {
    Write { lba: u64, data: Vec<u8> },
    Flush,
}

#[derive(Clone, Default)]
pub struct Disk {
    bytes: u64,
    pages: BTreeMap<u64, Arc<[u8; 4096]>>,
    pub writes: u64,
    pub log: Option<Arc<std::sync::Mutex<Vec<Event>>>>,
    /// Sectors that may still be read; a driver past it is taken to run in a circle.
    pub budget: Option<u64>,
}

impl Disk {
    pub fn new(image: &[u8]) -> Disk {
        let mut disk = Disk { bytes: image.len() as u64, ..Disk::default() };
        for (n, chunk) in image.chunks(4096).enumerate() {
            if chunk.iter().any(|&b| b != 0) {
                let mut page = [0u8; 4096];
                page[..chunk.len()].copy_from_slice(chunk);
                disk.pages.insert(n as u64, Arc::new(page));
            }
        }
        disk
    }

    pub fn sectors(&self) -> u64 {
        self.bytes / 512
    }

    pub fn image(&self) -> Vec<u8> {
        let mut out = vec![0; self.bytes as usize];
        for (&n, page) in &self.pages {
            let at = n as usize * 4096;
            let length = (out.len() - at).min(4096);
            out[at..at + length].copy_from_slice(&page[..length]);
        }
        out
    }

    /// The numbers of the 512-byte sectors that are not all zeros.
    pub fn used(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for (&n, page) in &self.pages {
            for (i, sector) in page.chunks(512).enumerate() {
                if sector.iter().any(|&b| b != 0) {
                    out.push(n * 8 + i as u64);
                }
            }
        }
        out
    }

    pub fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<()> {
        if let Some(left) = &mut self.budget {
            match left.checked_sub((buf.len() / 512) as u64) {
                Some(now) => *left = now,
                None => panic!("hang: the driver reads without end"),
            }
        }
        for (i, sector) in buf.chunks_mut(512).enumerate() {
            let n = lba + i as u64;
            match self.pages.get(&(n / 8)) {
                Some(page) => sector.copy_from_slice(&page[(n % 8) as usize * 512..][..512]),
                None => sector.fill(0),
            }
        }
        Ok(())
    }

    /// Changes sectors without it counting as a write of the driver.
    pub fn patch(&mut self, lba: u64, data: &[u8]) {
        for (i, sector) in data.chunks(512).enumerate() {
            let n = lba + i as u64;
            let page = self.pages.entry(n / 8).or_insert_with(|| Arc::new([0; 4096]));
            Arc::make_mut(page)[(n % 8) as usize * 512..][..sector.len()].copy_from_slice(sector);
        }
    }

    pub fn write(&mut self, lba: u64, buf: &[u8]) -> Result<()> {
        self.writes += 1;
        if let Some(log) = &self.log {
            log.lock().unwrap().push(Event::Write { lba, data: buf.to_vec() });
        }
        self.patch(lba, buf);
        Ok(())
    }

    pub fn flush(&mut self) {
        if let Some(log) = &self.log {
            log.lock().unwrap().push(Event::Flush);
        }
    }
}
