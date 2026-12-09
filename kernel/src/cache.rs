//! Write-through LRU cache in front of every disk. Small reads are served from
//! 32 KiB lines (which also reads ahead); large reads go straight to the disk.
//! Writes reach the device before `write` returns, so the ordering that the
//! filesystems rely on is unchanged, and `flush` is passed through.

use crate::block::{BlockDevice, Result};
use crate::sync::Mutex;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use core::sync::atomic::{AtomicU64, Ordering};

const LINE: usize = 32 * 1024;
const LINES: usize = 512; // 16 MiB per disk

pub static HITS: AtomicU64 = AtomicU64::new(0);
pub static MISSES: AtomicU64 = AtomicU64::new(0);

struct Line {
    data: Box<[u8]>,
    used: u64,
}

#[derive(Default)]
struct State {
    lines: BTreeMap<u64, Line>, // by line number
    by_age: BTreeMap<u64, u64>, // last use -> line number
    clock: u64,
    medium: Option<u32>, // the medium the lines were read from
}

impl State {
    fn touch(&mut self, number: u64) {
        self.clock += 1;
        if let Some(line) = self.lines.get_mut(&number) {
            self.by_age.remove(&line.used);
            line.used = self.clock;
            self.by_age.insert(self.clock, number);
        }
    }

    fn insert(&mut self, number: u64, data: Box<[u8]>) {
        if self.lines.len() >= LINES
            && let Some((_, oldest)) = self.by_age.pop_first()
        {
            self.lines.remove(&oldest);
        }
        self.lines.insert(number, Line { data, used: 0 });
        self.touch(number);
    }

    /// A drive with another medium in it: nothing read from the old one may be served any more.
    fn follow(&mut self, medium: Option<u32>) {
        if self.medium != medium {
            self.medium = medium;
            self.lines.clear();
            self.by_age.clear();
        }
    }

    fn remove(&mut self, number: u64) {
        if let Some(line) = self.lines.remove(&number) {
            self.by_age.remove(&line.used);
        }
    }
}

struct Cached {
    disk: Arc<dyn BlockDevice>,
    state: Mutex<State>, // also held during device access, to stay coherent
}

pub fn wrap(disk: Arc<dyn BlockDevice>) -> Arc<dyn BlockDevice> {
    Arc::new(Cached { disk, state: Mutex::new(State::default()) })
}

impl BlockDevice for Cached {
    fn allow_writes(&self, first: u64, count: u64) {
        self.disk.allow_writes(first, count);
    }

    fn raw(&self) -> Option<Arc<dyn BlockDevice>> {
        Some(self.disk.clone())
    }

    fn present(&self) -> bool {
        self.disk.present()
    }

    fn medium(&self) -> Option<u32> {
        self.disk.medium()
    }

    fn poll_medium(&self) {
        self.disk.poll_medium();
    }

    fn eject(&self) -> Result<()> {
        self.disk.eject()
    }

    fn sector_size(&self) -> usize {
        self.disk.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.disk.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let sector = self.disk.sector_size();
        let per_line = (LINE / sector) as u64;
        let sectors = (buf.len() / sector) as u64;
        // lines that would stick out past the end of the disk are not cached
        let cached_end = self.disk.sector_count() / per_line * per_line;
        if buf.len() >= 2 * LINE || buf.len() % sector != 0 || lba.checked_add(sectors).is_none_or(|e| e > cached_end) {
            return self.disk.read(lba, buf); // write-through: the disk is current
        }
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        let (mut at, mut done) = (lba, 0);
        while done < buf.len() {
            let number = at / per_line;
            let offset = (at % per_line) as usize * sector;
            let length = (LINE - offset).min(buf.len() - done);
            if state.lines.contains_key(&number) {
                HITS.fetch_add(1, Ordering::Relaxed);
                state.touch(number);
            } else {
                MISSES.fetch_add(1, Ordering::Relaxed);
                let mut data = vec![0; LINE].into_boxed_slice();
                if self.disk.read(number * per_line, &mut data).is_err() {
                    // a bad sector elsewhere in the line must not fail this read
                    return self.disk.read(lba, buf);
                }
                state.insert(number, data);
            }
            let line = &state.lines[&number].data;
            buf[done..done + length].copy_from_slice(&line[offset..offset + length]);
            done += length;
            at += (length / sector) as u64;
        }
        Ok(())
    }

    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let sector = self.disk.sector_size();
        let per_line = (LINE / sector) as u64;
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        let result = self.disk.write(lba, buf);
        // drop what the write touched, whether or not it succeeded
        let last = lba.saturating_add((buf.len() / sector).saturating_sub(1) as u64);
        for number in lba / per_line..=last / per_line {
            state.remove(number);
        }
        result
    }

    fn flush(&self) -> Result<()> {
        self.disk.flush()
    }
}
