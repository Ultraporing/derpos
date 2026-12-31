//! The attribute of an event and the reading side of its ring buffer.

use super::{result, syscall};
use std::sync::atomic::{AtomicU64, Ordering, fence};

pub const IP: u64 = 1;
pub const TID: u64 = 2;
pub const TIME: u64 = 4;
pub const ADDR: u64 = 8;
pub const CALLCHAIN: u64 = 0x20;
pub const PERIOD: u64 = 0x100;
pub const IDENTIFIER: u64 = 0x1_0000;
pub const EXCLUDE_KERNEL: u64 = 1 << 5 | 1 << 6;
pub const FREQUENCY: u64 = 1 << 10;
const PAGE: usize = 4096;

#[repr(C)]
pub struct Attr(pub [u64; 16]);

/// An event of type `kind` that samples every `period` what `sample` names.
pub fn attr(kind: u32, config: u64, period: u64, sample: u64) -> Attr {
    let mut words = [0; 16];
    words[0] = u64::from(kind) | 128 << 32;
    words[1] = config;
    words[2] = period;
    words[3] = sample;
    words[5] = EXCLUDE_KERNEL;
    words[6] = 1; // wakeup_events
    Attr(words)
}

pub fn breakpoint(address: u64, sample: u64) -> Attr {
    let mut a = attr(5, 0, 1, sample);
    a.0[6] = 1 | 2 << 32; // wakeup_events, a write
    a.0[7] = address;
    a.0[8] = 8;
    a
}

pub fn open(a: &Attr, thread: i64, cpu: i64) -> i64 {
    // SAFETY: the attribute is 128 bytes, as it says
    result(unsafe { syscall(298, a as *const Attr, thread, cpu, -1i64, 0u64) })
}

pub fn map(descriptor: i64, data_pages: usize) -> i64 {
    let length = (data_pages + 1) * PAGE;
    // SAFETY: a new mapping where the kernel chooses
    result(unsafe { syscall(9, 0usize, length, 3usize, 1usize, descriptor, 0usize) })
}

pub struct Ring {
    base: *mut u8,
    size: u64,
}

pub struct Record {
    pub kind: u32,
    pub words: Vec<u64>,
}

impl Ring {
    pub fn of(descriptor: i64, data_pages: usize) -> Option<Ring> {
        let base = map(descriptor, data_pages);
        (base > 0).then_some(Ring { base: base as *mut u8, size: (data_pages * PAGE) as u64 })
    }

    fn control(&self, at: usize) -> &AtomicU64 {
        // SAFETY: a word of the control page, which stays mapped
        unsafe { &*self.base.add(at).cast() }
    }

    pub fn head(&self) -> u64 {
        self.control(1024).load(Ordering::Acquire)
    }

    pub fn set_tail(&self, to: u64) {
        fence(Ordering::Release);
        self.control(1032).store(to, Ordering::Release);
    }

    /// Takes everything that is there.
    pub fn read(&self) -> Vec<Record> {
        let head = self.head();
        let mut at = self.control(1032).load(Ordering::Relaxed);
        let word = |at: u64| {
            // SAFETY: records are 8 byte aligned and the data pages wrap at their size
            unsafe { self.base.add(PAGE + (at % self.size) as usize).cast::<u64>().read_volatile() }
        };
        let mut records = Vec::new();
        while at < head {
            let header = word(at);
            let length = header >> 48;
            if length < 8 || length % 8 != 0 {
                break;
            }
            let words = (1..length / 8).map(|i| word(at + i * 8)).collect();
            records.push(Record { kind: header as u32, words });
            at += length;
        }
        self.set_tail(head);
        records
    }
}
