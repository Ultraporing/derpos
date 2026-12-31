//! The ring buffer of a sampling performance event, as `perf_event_open`'s `mmap` lays it out: a page of control
//! words, then a power of two of data pages that records wrap around in. Records are written from the timer and fault
//! paths. Everything the program can change there (the read position) is only compared, never trusted: the write
//! position is the kernel's own.

use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering, fence};

const PAGE: u64 = 4096;
const DATA_HEAD: u64 = 1024;
const DATA_TAIL: u64 = 1032;
pub const RECORD_LOST: u32 = 2;
pub const RECORD_SAMPLE: u32 = 9;
/// PERF_RECORD_MISC_USER.
pub const MISC_USER: u16 = 2;
/// The longest record there is (a sample with its call chain).
pub const LONGEST: usize = 704;

struct Position {
    head: u64,
    lost: u64,
    /// Bytes and records since the last wake up.
    bytes: u64,
    records: u32,
}

pub struct Ring {
    /// The control page, then the data pages.
    frames: Vec<u64>,
    /// The program reads it without telling how far it got (mapped read only).
    overwrite: bool,
    position: Lock<Position>,
    woken: AtomicBool,
}

/// When a reader is woken: every `events` records, or every `bytes` bytes, or at half the buffer.
#[derive(Clone, Copy, Default)]
pub struct Wake {
    pub events: u32,
    pub bytes: u32,
}

impl Ring {
    /// A buffer with `data` data pages (0 or a power of two); None without memory.
    pub fn new(data: u64, overwrite: bool) -> Option<Ring> {
        let mut frames = Vec::new();
        frames.try_reserve_exact(data as usize + 1).ok()?;
        for _ in 0..=data {
            let Some(frame) = crate::mem::alloc_frame() else {
                frames.iter().for_each(|&f| {
                    // SAFETY: allocated just now and given to nobody
                    unsafe { crate::mem::free_frame(f) }
                });
                return None;
            };
            // SAFETY: a frame that was just allocated
            unsafe { core::ptr::write_bytes(crate::phys::ptr::<u8>(frame), 0, PAGE as usize) };
            frames.push(frame);
        }
        let position = Lock::new(Position { head: 0, lost: 0, bytes: 0, records: 0 });
        let ring = Ring { frames, overwrite, position, woken: AtomicBool::new(false) };
        ring.control(1040).store_value(PAGE); // data_offset
        ring.control(1048).store_value(data * PAGE); // data_size
        Some(ring)
    }

    pub fn frames(&self) -> &[u64] {
        &self.frames
    }

    fn size(&self) -> u64 {
        (self.frames.len() as u64 - 1) * PAGE
    }

    fn control(&self, at: u64) -> Word {
        Word(crate::phys::ptr::<u64>(self.frames[0] + at))
    }

    /// Copies to the data area at position `at`, around the end.
    fn put(&self, at: u64, bytes: &[u8]) {
        let size = self.size();
        let mut done = 0;
        while done < bytes.len() {
            let offset = (at + done as u64) % size;
            let (page, within) = ((offset / PAGE) as usize + 1, offset % PAGE);
            let length = (bytes.len() - done).min((PAGE - within) as usize);
            // SAFETY: a data frame of this buffer, seen through the physical map
            unsafe {
                let to = crate::phys::ptr::<u8>(self.frames[page] + within);
                core::ptr::copy_nonoverlapping(bytes[done..].as_ptr(), to, length);
            }
            done += length;
        }
    }

    /// Writes `record` (its header filled in), with a `PERF_RECORD_LOST` of `lost_record` in front if records were
    /// dropped. Without room it is dropped and counted.
    pub fn write(&self, record: &[u8], lost_record: impl FnOnce(u64, &mut [u8; 80]) -> usize, wake: Wake) {
        let size = self.size();
        if size == 0 {
            return;
        }
        let mut position = self.position.lock();
        let mut lost = [0u8; 80];
        let before = if position.lost != 0 { lost_record(position.lost, &mut lost) } else { 0 };
        let length = (before + record.len()) as u64;
        let used = position.head.wrapping_sub(self.control(DATA_TAIL).load_value());
        if length > size || !self.overwrite && used.saturating_add(length) > size {
            position.lost += 1;
        } else {
            self.put(position.head, &lost[..before]);
            self.put(position.head + before as u64, record);
            position.head += length;
            position.lost = 0;
            fence(Ordering::Release); // the records are there before the head says so
            self.control(DATA_HEAD).store_value(position.head);
            position.bytes += length;
            position.records += 1;
        }
        let due = match (wake.events, wake.bytes) {
            (0, 0) => position.bytes >= size / 2,
            (0, bytes) => position.bytes >= u64::from(bytes),
            (events, _) => position.records >= events,
        };
        if due || position.lost != 0 {
            (position.bytes, position.records) = (0, 0);
            self.woken.store(true, Ordering::Release);
        }
    }

    /// Is there something a `poll` was to be woken for?
    pub fn ready(&self) -> bool {
        if !self.woken.load(Ordering::Acquire) {
            return false;
        }
        let caught_up = self.control(DATA_HEAD).load_value() == self.control(DATA_TAIL).load_value();
        if caught_up && !self.overwrite {
            self.woken.store(false, Ordering::Release);
        }
        !caught_up || self.overwrite
    }
}

/// A word of the control page, which the program reads and (the tail) writes.
struct Word(*mut u64);

impl Word {
    fn load_value(&self) -> u64 {
        // SAFETY: an aligned word of the control frame
        unsafe { self.0.read_volatile() }
    }

    fn store_value(&self, value: u64) {
        // SAFETY: as above
        unsafe { self.0.write_volatile(value) }
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        for &frame in &self.frames {
            // SAFETY: the buffer's own; every mapping of it is gone, since a process holds the event while it has one
            unsafe { crate::mem::free_frame(frame) }
        }
    }
}
