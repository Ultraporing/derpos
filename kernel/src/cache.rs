//! Write-through LRU cache in front of every disk. Small reads are served from 32 KiB lines; large reads go straight
//! to the disk, unless they continue a stream (below). Writes reach the device before `write` returns, so the
//! ordering that the file systems rely on is unchanged, and `flush` is passed through.
//!
//! Read-ahead: a miss on the line right after one read recently is taken as a sequential stream, and the lines after
//! it are fetched in the same request, as one larger read (so NVMe and AHCI move them with few big commands). The
//! window starts at 64 KiB and doubles with every further sequential miss up to 1 MiB; a miss anywhere else reads only
//! its own line. Read-ahead stops at the first line that is cached already and never adds more than the window to the
//! cache, whose size stays bounded by `LINES`. The last `STREAMS` places read are followed, each with its own window:
//! a file system looks at its own tables between two pieces of a file.
//!
//! Large reads (64 to 512 KiB) have a stream of their own: one that starts exactly where the last large read ended
//! comes from the lines, fetched 128 KiB to 1 MiB at a time. The small reads a file system makes in between (its own
//! tables) do not disturb it.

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
/// Places followed for small reads.
const STREAMS: usize = 8;
/// The largest read that is served from the lines when it continues a stream; its window starts at `FIRST_AHEAD` lines.
const STREAM_MAX: usize = 512 * 1024;
const FIRST_AHEAD: u64 = 4;

pub static HITS: AtomicU64 = AtomicU64::new(0);
pub static MISSES: AtomicU64 = AtomicU64::new(0);
/// Lines fetched ahead of a sequential stream.
pub static AHEAD: AtomicU64 = AtomicU64::new(0);

struct Line {
    data: Box<[u8]>,
    used: u64,
}

/// A place read by small reads.
#[derive(Clone, Copy)]
struct Place {
    next: u64,   // the line after the last one read there: a miss on it is sequential
    window: u64, // lines such a miss reads
}

const NOWHERE: Place = Place { next: u64::MAX, window: MIN_WINDOW };

struct State {
    lines: BTreeMap<u64, Line>, // by line number
    by_age: BTreeMap<u64, u64>, // last use -> line number
    clock: u64,
    medium: Option<u32>,      // the medium the lines were read from
    places: [Place; STREAMS], // the most recently used first
    stream: u64,              // the sector after the last large read: a large one from there continues the stream
    ahead: u64,               // lines a miss of that stream reads
}

impl State {
    fn new() -> State {
        State {
            lines: BTreeMap::new(),
            by_age: BTreeMap::new(),
            clock: 0,
            medium: None,
            places: [NOWHERE; STREAMS],
            stream: u64::MAX,
            ahead: FIRST_AHEAD,
        }
    }

    /// Line `number` is read by a small read: moves the place it belongs to (or a new one, for the oldest) to the
    /// front. Returns whether the line follows that place, so that a miss on it is sequential.
    fn visit(&mut self, number: u64) -> bool {
        let found = self.places.iter().position(|p| p.next == number || p.next == number + 1);
        let at = found.unwrap_or(STREAMS - 1);
        let mut place = found.map_or(NOWHERE, |i| self.places[i]);
        let sequential = place.next == number;
        place.next = number + 1;
        self.places.copy_within(..at, 1);
        self.places[0] = place;
        sequential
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
            self.places = [NOWHERE; STREAMS];
            self.stream = u64::MAX;
            self.ahead = FIRST_AHEAD;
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
        len < 2 * LINE && self.fits(lba, len)
    }

    /// A large read that may come from the lines when it continues a stream; a larger one does not even take the lock.
    fn streamable(len: usize) -> bool {
        (2 * LINE..=STREAM_MAX).contains(&len)
    }

    /// A large read: does it go on where the last one ended?
    fn continues(&self, state: &mut State, lba: u64, len: usize) -> bool {
        let next = lba.saturating_add((len / self.disk.sector_size()) as u64);
        let continued = core::mem::replace(&mut state.stream, next) == lba;
        if !continued {
            state.ahead = FIRST_AHEAD;
        }
        continued && self.fits(lba, len)
    }

    /// Whole sectors that lie in whole lines of the disk.
    fn fits(&self, lba: u64, len: usize) -> bool {
        let sector = self.disk.sector_size();
        let per_line = self.per_line();
        let cached_end = self.disk.sector_count() / per_line * per_line;
        len % sector == 0 && lba.checked_add((len / sector) as u64).is_some_and(|e| e <= cached_end)
    }

    /// A read that goes to the disk, counted for the task manager.
    fn disk_read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        crate::block::count_read(buf.len());
        self.disk.read(lba, buf)
    }

    /// Brings line `number` into the cache, with up to `wanted - 1` of the lines after it in the same read. False:
    /// those could not be read, so no window may stay large.
    fn fetch(&self, state: &mut State, number: u64, wanted: u64) -> Result<bool> {
        let per_line = self.per_line();
        let lines_end = self.disk.sector_count() / per_line;
        let mut count = 1;
        while count < wanted && number + count < lines_end && !state.lines.contains_key(&(number + count)) {
            count += 1;
        }
        let mut data = vec![0; count as usize * LINE];
        let mut whole = true;
        if count > 1 && self.disk_read(number * per_line, &mut data).is_err() {
            // a bad sector further on must not fail this read: only the line itself
            (count, whole) = (1, false);
            data.truncate(LINE);
        }
        if count == 1 {
            self.disk_read(number * per_line, &mut data)?;
        }
        AHEAD.fetch_add(count - 1, Ordering::Relaxed);
        if count == 1 {
            state.insert(number, data.into_boxed_slice()); // no copy for the common single line
        } else {
            for (i, line) in data.chunks(LINE).enumerate() {
                state.insert(number + i as u64, line.into());
            }
        }
        state.touch(number); // the line asked for is the most recent, whatever the read-ahead pushed out
        Ok(whole)
    }

    /// A read from the lines (`cacheable` or `continues` allowed it), with the state held.
    fn read_cached(&self, state: &mut State, lba: u64, buf: &mut [u8], stream: bool) -> Result<()> {
        let sector = self.disk.sector_size();
        let per_line = self.per_line();
        let (mut at, mut done) = (lba, 0);
        while done < buf.len() {
            let number = at / per_line;
            let offset = (at % per_line) as usize * sector;
            let length = (LINE - offset).min(buf.len() - done);
            // large reads of a stream leave the places of the small ones alone
            let sequential = !stream && state.visit(number);
            if state.lines.contains_key(&number) {
                HITS.fetch_add(1, Ordering::Relaxed);
                state.touch(number);
            } else {
                MISSES.fetch_add(1, Ordering::Relaxed);
                let wanted = if stream {
                    // the rest of this read at least, and more the longer the stream goes on
                    let rest = (offset + buf.len() - done).div_ceil(LINE) as u64;
                    let wanted = rest.max(state.ahead);
                    state.ahead = (state.ahead * 2).min(MAX_WINDOW);
                    wanted
                } else if sequential {
                    let wanted = state.places[0].window;
                    state.places[0].window = (wanted * 2).min(MAX_WINDOW);
                    wanted
                } else {
                    1
                };
                match self.fetch(state, number, wanted) {
                    Ok(true) => {}
                    Ok(false) if stream => state.ahead = FIRST_AHEAD,
                    Ok(false) => state.places[0].window = MIN_WINDOW,
                    // a bad sector elsewhere in the line must not fail this read
                    Err(_) => return self.disk_read(lba, buf),
                }
            }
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
        let small = self.cacheable(lba, buf.len());
        if !small && !Self::streamable(buf.len()) {
            return self.disk_read(lba, buf); // very large, or past the last whole line
        }
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        if !small && !self.continues(&mut state, lba, buf.len()) {
            drop(state);
            return self.disk_read(lba, buf);
        }
        self.read_cached(&mut state, lba, buf, !small)
    }

    /// Small requests and those of a stream are served from the lines, the others go to the disk together as one
    /// batch. The state is
    /// held for the whole batch, so no write can come between.
    fn read_many(&self, requests: &mut [Request<'_>]) {
        let mut state = self.state.lock();
        state.follow(self.disk.medium());
        let mut direct = Vec::new();
        let mut placed = Vec::new();
        for (i, r) in requests.iter_mut().enumerate() {
            let small = self.cacheable(r.lba, r.buf.len());
            if small || (Self::streamable(r.buf.len()) && self.continues(&mut state, r.lba, r.buf.len())) {
                r.result = self.read_cached(&mut state, r.lba, r.buf, !small);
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

    fn losses(&self) -> u64 {
        self.disk.losses()
    }
}

/// A disk in memory that counts its read commands.
struct Ram {
    data: Mutex<Vec<u8>>,
    reads: AtomicU64,
}

impl BlockDevice for Ram {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        (self.data.lock().len() / 512) as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let at = lba as usize * 512;
        buf.copy_from_slice(self.data.lock().get(at..at + buf.len()).ok_or("past the end")?);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let at = lba as usize * 512;
        self.data.lock().get_mut(at..at + buf.len()).ok_or("past the end")?.copy_from_slice(buf);
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        Ok(())
    }
}

/// A disk of zeros in memory, for self tests elsewhere.
pub fn ram(sectors: usize) -> Arc<dyn BlockDevice> {
    Arc::new(Ram { data: Mutex::new(vec![0; sectors * 512]), reads: AtomicU64::new(0) })
}

/// A file read in 64 KiB pieces, with a look at the file system's own data before each: few commands, right data,
/// also after a write into what was read ahead. Large reads here and there stay one command each.
pub fn selftest() -> bool {
    const PIECE: usize = 64 * 1024;
    const SECTORS: u64 = (PIECE / 512) as u64;
    let pattern: Vec<u8> = (0..32 * PIECE).map(|i| (i / 512 * 7 + i) as u8).collect();
    let ram = Arc::new(Ram { data: Mutex::new(pattern.clone()), reads: AtomicU64::new(0) });
    let commands = |since: u64| ram.reads.load(Ordering::Relaxed) - since;
    let same = |buf: &[u8], piece: usize| buf == &pattern[piece * PIECE..][..PIECE];
    let (mut buf, mut small) = (vec![0; PIECE], vec![0; 4096]);

    let disk = wrap(ram.clone());
    let mut ok = true;
    for piece in 1..32 {
        ok &= disk.read(0, &mut small).is_ok();
        ok &= disk.read(piece as u64 * SECTORS, &mut buf).is_ok() && same(&buf, piece);
    }
    ok &= commands(0) <= 10;

    // the same through `read_many`, the way of the file systems that batch
    let (disk, before) = (wrap(ram.clone()), commands(0));
    for piece in 0..32 {
        let mut request = [Request::new(piece as u64 * SECTORS, &mut buf)];
        disk.read_many(&mut request);
        ok &= request[0].result.is_ok() && same(&buf, piece);
    }
    ok &= commands(before) <= 10;

    // a write lands in lines that were read ahead: the next read sees it
    let (disk, new) = (wrap(ram.clone()), [0x5A; 512]);
    for piece in 0..3 {
        ok &= disk.read(piece * SECTORS, &mut buf).is_ok();
    }
    ok &= disk.write(3 * SECTORS, &new).is_ok() && disk.read(3 * SECTORS, &mut buf).is_ok() && buf[..512] == new;

    let (disk, before) = (wrap(ram.clone()), commands(0));
    for piece in [20, 10, 28, 6] {
        ok &= disk.read(piece as u64 * SECTORS, &mut buf).is_ok() && same(&buf, piece);
    }
    ok &= commands(before) == 4;

    // a file read in 4 KiB pieces with the file system's tables, in two other places, looked at before each
    let (disk, before) = (wrap(ram.clone()), commands(0));
    for sector in (16 * SECTORS..32 * SECTORS).step_by(8) {
        ok &= disk.read(0, &mut small).is_ok() && disk.read(8 * SECTORS, &mut small).is_ok();
        ok &= disk.read(sector, &mut small).is_ok() && small == pattern[sector as usize * 512..][..4096];
    }
    ok && commands(before) <= 10
}
