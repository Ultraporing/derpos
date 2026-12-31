//! What a sampling event puts into its ring buffer (`PERF_RECORD_SAMPLE`): taken only of user mode, so nothing of
//! the kernel's addresses or data gets there.

use super::perf::Event;
use super::ring::{LONGEST, MISC_USER, RECORD_LOST, RECORD_SAMPLE};
use crate::cpu::{self, Frame};

/// PERF_SAMPLE_*.
pub const IP: u64 = 1;
pub const TID: u64 = 2;
pub const TIME: u64 = 4;
pub const ADDR: u64 = 8;
pub const READ: u64 = 0x10;
pub const CALLCHAIN: u64 = 0x20;
pub const ID: u64 = 0x40;
pub const CPU: u64 = 0x80;
pub const PERIOD: u64 = 0x100;
pub const STREAM_ID: u64 = 0x200;
pub const IDENTIFIER: u64 = 0x1_0000;
/// What can be sampled.
pub const KNOWN: u64 = IP | TID | TIME | ADDR | READ | CALLCHAIN | ID | CPU | PERIOD | STREAM_ID | IDENTIFIER;
/// PERF_CONTEXT_USER: what follows in a call chain is user mode.
const CONTEXT_USER: u64 = -512i64 as u64;
const DEEPEST: usize = 64;

pub fn nanoseconds(ticks: u64) -> u64 {
    (ticks as u128 * 1_000_000_000 / cpu::tsc_per_second().max(1) as u128) as u64
}

struct Record {
    bytes: [u8; LONGEST],
    length: usize,
}

impl Record {
    fn new() -> Record {
        Record { bytes: [0; LONGEST], length: 8 }
    }

    fn word(&mut self, value: u64) {
        if let Some(to) = self.bytes.get_mut(self.length..self.length + 8) {
            to.copy_from_slice(&value.to_le_bytes());
            self.length += 8;
        }
    }

    fn pair(&mut self, low: u32, high: u32) {
        self.word(u64::from(low) | u64::from(high) << 32);
    }

    fn finish(&mut self, kind: u32, misc: u16) -> &[u8] {
        self.bytes[..4].copy_from_slice(&kind.to_le_bytes());
        self.bytes[4..6].copy_from_slice(&misc.to_le_bytes());
        self.bytes[6..8].copy_from_slice(&(self.length as u16).to_le_bytes());
        &self.bytes[..self.length]
    }
}

/// Who was sampled where.
pub struct At<'a> {
    pub frame: &'a Frame,
    /// The process and thread of the sampled thread.
    pub pid: u32,
    pub tid: u32,
    pub cpu: usize,
    pub address: u64,
}

/// The call chain by frame pointers, through pages the running program may read itself.
fn chain(record: &mut Record, frame: &Frame) {
    let count_at = record.length;
    record.word(0);
    record.word(CONTEXT_USER);
    record.word(frame.rip);
    let mut entries = 2;
    let mut pointer = frame.saved[8];
    while frame.cs != cpu::USER32_CODE && entries < DEEPEST && pointer % 8 == 0 && pointer != 0 {
        let readable = |at: u64| crate::process::user_page(at);
        if !readable(pointer) || !readable(pointer.wrapping_add(8)) {
            break;
        }
        // the page may go while this is read: another thread unmaps it
        let words = (crate::usercopy::try_read(pointer), crate::usercopy::try_read(pointer.wrapping_add(8)));
        let (Some(next), Some(back)) = words else { break };
        if back == 0 {
            break;
        }
        record.word(back);
        entries += 1;
        if next <= pointer {
            break; // stacks grow down: the callers lie above
        }
        pointer = next;
    }
    record.bytes[count_at..count_at + 8].copy_from_slice(&(entries as u64).to_le_bytes());
}

/// Appends a sample of `event` to its buffer, if it has one.
pub fn take(event: &Event, at: &At, period: u64) {
    let ring = event.ring.lock();
    let Some(ring) = ring.as_ref() else { return };
    let wanted = event.spec.sample_type;
    let time = nanoseconds(cpu::rdtsc());
    let mut record = Record::new();
    if wanted & IDENTIFIER != 0 {
        record.word(event.id);
    }
    if wanted & IP != 0 {
        record.word(at.frame.rip);
    }
    if wanted & TID != 0 {
        record.pair(at.pid, at.tid);
    }
    if wanted & TIME != 0 {
        record.word(time);
    }
    if wanted & ADDR != 0 {
        record.word(at.address);
    }
    for (bit, value) in [(ID, event.id), (STREAM_ID, event.id)] {
        if wanted & bit != 0 {
            record.word(value);
        }
    }
    if wanted & CPU != 0 {
        record.pair(at.cpu as u32, 0);
    }
    if wanted & PERIOD != 0 {
        record.word(period);
    }
    if wanted & READ != 0 {
        record.word(event.count.load(core::sync::atomic::Ordering::Relaxed));
        let times = [(1, &event.time_enabled), (2, &event.time_running)];
        for (bit, value) in times {
            if event.spec.read_format & bit != 0 {
                record.word(value.load(core::sync::atomic::Ordering::Relaxed));
            }
        }
        if event.spec.read_format & 4 != 0 {
            record.word(event.id);
        }
    }
    if wanted & CALLCHAIN != 0 {
        chain(&mut record, at.frame);
    }
    let lost = |count: u64, out: &mut [u8; 80]| {
        let mut record = Record::new();
        record.word(event.id);
        record.word(count);
        if event.spec.sample_id_all {
            if wanted & TID != 0 {
                record.pair(at.pid, at.tid);
            }
            for (bit, value) in [(TIME, time), (ID, event.id), (STREAM_ID, event.id)] {
                if wanted & bit != 0 {
                    record.word(value);
                }
            }
            if wanted & CPU != 0 {
                record.pair(at.cpu as u32, 0);
            }
            if wanted & IDENTIFIER != 0 {
                record.word(event.id);
            }
        }
        let bytes = record.finish(RECORD_LOST, 0);
        out[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    };
    ring.write(record.finish(RECORD_SAMPLE, MISC_USER), lost, event.spec.wake);
}
