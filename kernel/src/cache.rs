//! Write-through LRU cache in front of every disk. Small reads are served from 32 KiB lines; large reads go straight
//! to the disk. Writes reach the device before `write` returns, so the ordering that the file systems rely on is
//! unchanged, and `flush` is passed through.
//!
//! Read-ahead: a miss on the line right after the last one read is taken as a sequential stream, and the lines after
//! it are fetched in the same request, as one larger read (so NVMe and AHCI move them with few big commands). The
//! window starts at 64 KiB and doubles with every further sequential miss up to 1 MiB; a miss anywhere else reads only
//! its own line and shrinks the window again. Read-ahead stops at the first line that is cached already and never
//! adds more than the window to the cache, whose size stays bounded by `LINES`. One stream per disk is followed.

use crate::block::{BlockDevice, Request, Result};
use crate::sync::Mutex;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const LINE: usize = 32 * 1024;
const LINES: usize = 512; // 16 MiB per disk
/// Read-ahead window in lines: 64 KiB to 1 MiB.
const MIN_WINDOW: u64 = 2;
const MAX_WINDOW: u64 = 32;

pub static HITS: AtomicU64 = AtomicU64::new(0);
pub static MISSES: AtomicU64 = AtomicU64::new(0);
/// Lines fetched ahead of a sequential stream.
pub static AHEAD: AtomicU64 = AtomicU64::new(0);

struct Line {
    data: Box<[u8]>,
    used: u64,
}

struct State {
    lines: BTreeMap<u64, Line>, // by line number
    by_age: BTreeMap<u64, u64>, // last use -> line number
    clock: u64,
    medium: Option<u32>, // the medium the lines were read from
    next: u64,           // the line after the last one read: a miss there is sequential
    window: u64,         // lines a sequential miss reads
}

impl State {
    fn new() -> State {
        State {
            lines: BTreeMap::new(),
            by_age: BTreeMap::new(),
            clock: 0,
            medium: None,
            next: u64::MAX,
            window: MIN_WINDOW,
        }
    }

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

    /// A drive with another medium in it: nothing read from the old one may be served any more, and the stream that
    /// was followed is gone too.
    fn follow(&mut self, medium: Option<u32>) {
        if self.medium != medium {
            self.medium = medium;
            self.lines.clear();
            self.by_age.clear();
            self.next = u64::MAX;
            self.window = MIN_WINDOW;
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
    Arc::new(Cached { disk, state: Mutex::new(State::new()) })
}

impl Cached {
    fn per_line(&self) -> u64 {
        (LINE / self.disk.sector_size()) as u64
    }

    /// Served from the lines? Lines that would stick out past the end of the disk are not cached, and large reads
    /// go straight to the disk (write-through: the disk is current).
    fn cacheable(&self, lba: u64, len: usize) -> bool {
        let sector = self.disk.sector_size();
        let per_line = self.per_line();
        let cached_end = self.disk.sector_count() / per_line * per_line;
        len < 2 * LINE && len % sector == 0 && lba.checked_add((len / sector) as u64).is_some_and(|e| e <= cached_end)
    }

    /// A read that goes to the disk, counted for the task manager.
    fn disk_read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        crate::block::count_read(buf.len());
        self.disk.read(lba, buf)
    }

    /// Brings line `number` into the cache, with the lines after it if the access is sequential.
    fn fetch(&self, state: &mut State, number: u64) -> Result<()> {
        let per_line = self.per_line();
        let lines_end = self.disk.sector_count() / per_line;
        let sequential = number == state.next;
        let wanted = if sequential { state.window } else { 1 };
        let mut count = 1;
        while count < wanted && number + count < lines_end && !state.lines.contains_key(&(number + count)) {
            count += 1;
        }
        let mut data = vec![0; count as usize * LINE];
        if count > 1 && self.disk_read(number * per_line, &mut data).is_err() {
            // a bad sector further on must not fail this read: only the line itself
            (count, state.window) = (1, MIN_WINDOW);
            data.truncate(LINE);
        }
        if count == 1 {
            self.disk_read(number * per_line, &mut data)?;
        }
        state.window = if sequential { (state.window * 2).min(MAX_WINDOW) } else { MIN_WINDOW };
        AHEAD.fetch_add(count - 1, Ordering::Relaxed);
        if count == 1 {
            state.insert(number, data.into_boxed_slice()); // no copy for the common single line
        } else {
            for (i, line) in data.chunks(LINE).enumerate() {
                state.insert(number + i as u64, line.into());
            }
        }
        state.touch(number); // the line asked for is the most recent, whatever the read-ahead pushed out
        Ok(())
    }

    /// A read that `cacheable` allows, with the state held.
    fn read_cached(&self, state: &mut State, lba: u64, buf: &mut [u8]) -> Result<()> {
        let sector = self.disk.sector_size();
        let per_line = self.per_line();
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
                if self.fetch(state, number).is_err() {
                    // a bad sector elsewhere in the line must not fail this read
                    return self.disk_read(lba, buf);
                }
            }
            state.next = number + 1;
            let line = &state.lines[&number].data;
            buf[done..done + length].copy_from_slice(&line[offset..offset + length]);
            done += length;
            at += (length / sector) as u64;
        }
        Ok(())
    }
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
        if !self.cacheable(lba, buf.len()) {
            return self.disk_read(lba, buf);
        }
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        self.read_cached(&mut state, lba, buf)
    }

    /// Small requests are served from the lines, the large ones go to the disk together as one batch. The state is
    /// held for the whole batch, so no write can come between.
    fn read_many(&self, requests: &mut [Request<'_>]) {
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        let mut direct = Vec::new();
        let mut placed = Vec::new();
        for (i, r) in requests.iter_mut().enumerate() {
            if self.cacheable(r.lba, r.buf.len()) {
                r.result = self.read_cached(&mut state, r.lba, r.buf);
            } else {
                direct.push(Request::new(r.lba, core::mem::take(&mut r.buf)));
                placed.push(i);
            }
        }
        if direct.is_empty() {
            return;
        }
        crate::block::count_read(direct.iter().map(|r| r.buf.len()).sum());
        self.disk.read_many(&mut direct);
        for (r, i) in direct.into_iter().zip(placed) {
            requests[i].result = r.result;
            requests[i].buf = r.buf;
        }
    }

    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let sector = self.disk.sector_size();
        let per_line = self.per_line();
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        crate::block::count_written(buf.len());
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
