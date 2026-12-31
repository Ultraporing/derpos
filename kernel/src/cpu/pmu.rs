//! The performance monitoring counters: Intel's architectural ones (CPUID 0xA) and AMD's core counters. Only the
//! general counters are programmed, one thread's at a time (`task/perf.rs`), and only for user mode. Every other
//! counter RDPMC can reach is zeroed and left off, so that a program that may execute RDPMC learns nothing of others.

use super::{Frame, features::leaf, rdmsr};
use crate::task::MAX_CPUS;
use core::arch::{asm, naked_asm};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Bits of an event select register.
pub const USR: u64 = 1 << 16;
const ENABLE: u64 = 1 << 22;
/// What of a raw event a program chooses: event, unit mask, edge, invert, counter mask, AMD's event bits 8 to 11.
const RAW: u64 = 0xFF84_FFFF;
/// AMD's event bits 8 to 11, from family 0x10 on; reserved (#GP) everywhere else.
const RAW_AMD_EVENT: u64 = 0xF << 32;
const CR4_PCE: u64 = 1 << 8;

const INTEL: u32 = 1;
const AMD: u32 = 2;
/// AMD with PerfCtrExtCore: six counters in pairs.
const AMD_EXTENDED: u32 = 3;
const MOST: u32 = 8;

/// Per CPU (hybrid processors differ): counters | width << 8 | kind << 16.
static INFO: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
static PCE: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// WRMSR of a value that the processor may refuse; 0 in rax. `recover` turns its #GP into 1.
#[unsafe(naked)]
extern "sysv64" fn guarded_wrmsr(_low: u32, _high: u32, _msr: u32) -> u32 {
    naked_asm!("mov ecx, edx", "mov eax, edi", "mov edx, esi", "wrmsr", "xor eax, eax", "ret")
}
/// The bytes before and of `wrmsr` in `guarded_wrmsr`, and of the `xor` behind it.
const BEFORE: u64 = 6;
const SKIP: u64 = 4;

/// Writes a counter register; false if the processor refused the value (#GP), and nothing happened.
fn wrmsr(msr: u32, value: u64) -> bool {
    guarded_wrmsr(value as u32, (value >> 32) as u32, msr) == 0
}

/// A #GP of kernel mode: was it `guarded_wrmsr`'s? Then it returns that it failed.
pub fn recover(frame: &mut Frame) -> bool {
    if frame.rip != guarded_wrmsr as *const () as u64 + BEFORE {
        return false;
    }
    frame.rip += SKIP;
    frame.saved[14] = 1;
    frame.error = 0;
    true
}

/// For `selftest`: a refused write comes back (the x2APIC's read only id register), and a raw event of a program holds
/// no bit that this processor reserves.
pub fn selftest() -> bool {
    let reserved = if wide_events() { 0 } else { RAW_AMD_EVENT };
    !wrmsr(0x802, 0) && raw(u64::MAX) & (reserved | 0xFFFF_FFF0_007B_0000) == 0
}

fn info(cpu: usize) -> (u32, u32, u32) {
    let v = INFO[cpu].load(Ordering::Relaxed);
    (v & 0xFF, v >> 8 & 0xFF, v >> 16)
}

/// General counters of a CPU; 0 without a performance monitoring unit that DerpOS knows.
pub fn counters(cpu: usize) -> usize {
    info(cpu).0 as usize
}

pub fn width(cpu: usize) -> u32 {
    info(cpu).1
}

/// The select and the count register of general counter `i`.
fn registers(kind: u32, i: u32) -> (u32, u32) {
    match kind {
        INTEL => (0x186 + i, 0xC1 + i),
        AMD => (0xC001_0000 + i, 0xC001_0004 + i),
        _ => (0xC001_0200 + 2 * i, 0xC001_0201 + 2 * i),
    }
}

fn vendor(intel_or_amd: &[u8; 4]) -> bool {
    leaf(0, 0).ebx == u32::from_le_bytes(*intel_or_amd)
}

fn found(cpu: usize, counters: u32, width: u32, kind: u32) {
    INFO[cpu].store(counters.min(MOST) | width << 8 | kind << 16, Ordering::Relaxed);
}

/// On the calling CPU, which is number `cpu`.
pub fn init(cpu: usize) {
    if vendor(b"Genu") {
        let a = leaf(0xA, 0);
        let (version, counters, width) = (a.eax & 0xFF, a.eax >> 8 & 0xFF, a.eax >> 16 & 0xFF);
        if version == 0 || counters == 0 || !(32..=63).contains(&width) {
            return;
        }
        for i in 0..counters.min(MOST) {
            let (select, count) = registers(INTEL, i);
            // a PMU that does not take these is not one DerpOS can use
            if !(wrmsr(select, 0) && wrmsr(count, 0)) {
                return;
            }
        }
        if version >= 2 {
            wrmsr(0x38D, 0); // the fixed counters stay off
            for i in 0..a.edx & 0x1F {
                wrmsr(0x309 + i, 0);
            }
            wrmsr(0x38F, (1u64 << counters.min(MOST)) - 1); // PERF_GLOBAL_CTRL
        }
        found(cpu, counters, width, INTEL);
    } else if vendor(b"Auth") || vendor(b"Hygo") {
        let features = leaf(0x8000_0001, 0).ecx;
        let extended = features >> 23 & 1 != 0;
        // a hypervisor without a virtual PMU may fault on the old registers: it has to announce the newer ones
        if !extended && (leaf(1, 0).ecx >> 31 != 0 || leaf(1, 0).eax >> 8 & 0xF < 6) {
            return;
        }
        let (kind, counters) = if extended { (AMD_EXTENDED, 6) } else { (AMD, 4) };
        for i in 0..counters {
            let (select, count) = registers(kind, i);
            if !(wrmsr(select, 0) && wrmsr(count, 0)) {
                return;
            }
        }
        // northbridge and cache counters, which RDPMC reaches too
        for (bit, base, many) in [(24, 0xC001_0240u32, 4), (28, 0xC001_0230, 6)] {
            if features >> bit & 1 != 0 {
                for i in 0..many {
                    wrmsr(base + 2 * i, 0);
                    wrmsr(base + 2 * i + 1, 0);
                }
            }
        }
        found(cpu, counters, 48, kind);
    }
}

/// Counter `i` of this CPU counts `event` in user mode from 0 on.
pub fn start(cpu: usize, i: usize, event: u64) {
    let (select, count) = registers(info(cpu).2, i as u32);
    wrmsr(count, 0);
    // a select the processor refuses leaves the counter off: it counts nothing
    wrmsr(select, event | ENABLE);
}

/// What counter `i` counted; it is off and 0 afterwards.
pub fn stop(cpu: usize, i: usize) -> u64 {
    let (_, width, kind) = info(cpu);
    let (select, count) = registers(kind, i as u32);
    wrmsr(select, 0);
    let value = rdmsr(count) & ((1u64 << width) - 1);
    wrmsr(count, 0);
    value
}

/// May the running program execute RDPMC on this CPU?
pub fn set_rdpmc(cpu: usize, on: bool) {
    if PCE[cpu].swap(on, Ordering::Relaxed) == on {
        return;
    }
    // SAFETY: CR4.PCE exists on every 64 bit processor
    unsafe {
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) if on { cr4 | CR4_PCE } else { cr4 & !CR4_PCE });
    }
}

/// Do event selects have AMD's upper event bits here?
fn wide_events() -> bool {
    let eax = leaf(1, 0).eax;
    (vendor(b"Auth") || vendor(b"Hygo")) && (eax >> 8 & 0xF) + (eax >> 20 & 0xFF) >= 0x10
}

/// The select of a raw event.
pub fn raw(config: u64) -> u64 {
    config & (RAW | if wide_events() { RAW_AMD_EVENT } else { 0 })
}

/// The select of Linux' generic hardware event `id` (PERF_COUNT_HW_*) on this processor; None if it has none.
pub fn generic(id: u64) -> Option<u64> {
    let pick = |event: u64, mask: u64| Some(event & 0xFF | (event >> 8) << 32 | mask << 8);
    if vendor(b"Genu") {
        let a = leaf(0xA, 0);
        // a set bit of EBX: the event is not there
        let has = |bit: u32| bit < a.eax >> 24 && a.ebx >> bit & 1 == 0;
        let (bit, event, mask) = match id {
            0 => (0, 0x3C, 0),
            1 => (1, 0xC0, 0),
            2 => (3, 0x2E, 0x4F),
            3 => (4, 0x2E, 0x41),
            4 => (5, 0xC4, 0),
            5 => (6, 0xC5, 0),
            6 | 9 => (2, 0x3C, 1),
            _ => return None,
        };
        return if has(bit) { pick(event, mask) } else { None };
    }
    let eax = leaf(1, 0).eax;
    let zen = (eax >> 8 & 0xF) + (eax >> 20 & 0xFF) >= 0x17;
    match (id, zen) {
        (0, _) => pick(0x76, 0),
        (1, _) => pick(0xC0, 0),
        (2, false) => pick(0x7D, 0x07),
        (2, true) => pick(0x60, 0xFF),
        (3, false) => pick(0x7E, 0x07),
        (3, true) => pick(0x64, 0x09),
        (4, _) => pick(0xC2, 0),
        (5, _) => pick(0xC3, 0),
        (7, false) => pick(0xD0, 0),
        (7, true) => pick(0xA9, 0),
        (8, false) => pick(0xD1, 0),
        (9, true) => pick(0x120, 0x01),
        _ => None,
    }
}
