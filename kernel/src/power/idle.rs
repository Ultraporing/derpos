//! Processor idle states, as Linux chooses them: Intel's known models from a table (as `intel_idle`), otherwise what
//! the firmware's `_CST` says, otherwise MWAIT's C1 on Intel and HLT everywhere else. Under a hypervisor only HLT.
//! How deep an idle processor goes follows how long it has slept lately (as the `menu` governor, much simpler).

use super::cst::{self, Cst, Entry};
use super::detect::{Features, Vendor};
use crate::task::{self, MAX_CPUS};
use crate::{cpu, println};
use core::arch::asm;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

pub const MAX_STATES: usize = 9;
/// In the performance profile no state that takes longer to leave.
const QUICK_US: u32 = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct State {
    pub name: &'static str,
    pub entry: Entry,
    pub latency_us: u32,
    /// How long the sleep has to last to be worth it.
    pub residency_us: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Table {
    states: [State; MAX_STATES],
    count: usize,
}

const HALT: State = State { name: "C1", entry: Entry::Halt, latency_us: 1, residency_us: 1 };

const fn mwait(name: &'static str, hint: u32, latency_us: u32, residency_us: u32) -> State {
    State { name, entry: Entry::Mwait(hint), latency_us, residency_us }
}

const SANDY_BRIDGE: [State; 5] = [
    mwait("C1", 0x00, 2, 2),
    mwait("C1E", 0x01, 10, 20),
    mwait("C3", 0x10, 80, 211),
    mwait("C6", 0x20, 104, 345),
    mwait("C7", 0x30, 109, 345),
];
const HASWELL: [State; 8] = [
    mwait("C1", 0x00, 2, 2),
    mwait("C1E", 0x01, 10, 20),
    mwait("C3", 0x10, 33, 100),
    mwait("C6", 0x20, 133, 400),
    mwait("C7s", 0x32, 166, 500),
    mwait("C8", 0x40, 300, 900),
    mwait("C9", 0x50, 600, 1800),
    mwait("C10", 0x60, 2600, 7700),
];
const SKYLAKE: [State; 8] = [
    mwait("C1", 0x00, 2, 2),
    mwait("C1E", 0x01, 10, 20),
    mwait("C3", 0x10, 70, 100),
    mwait("C6", 0x20, 85, 200),
    mwait("C7s", 0x33, 124, 800),
    mwait("C8", 0x40, 200, 800),
    mwait("C9", 0x50, 480, 5000),
    mwait("C10", 0x60, 890, 5000),
];
const SKYLAKE_SERVER: [State; 3] = [mwait("C1", 0x00, 2, 2), mwait("C1E", 0x01, 10, 20), mwait("C6", 0x20, 133, 600)];
const ALDER_LAKE: [State; 5] = [
    mwait("C1", 0x00, 1, 1),
    mwait("C1E", 0x01, 2, 4),
    mwait("C6", 0x20, 220, 600),
    mwait("C8", 0x40, 280, 800),
    mwait("C10", 0x60, 680, 2000),
];

fn intel_model(model: u32) -> Option<&'static [State]> {
    Some(match model {
        0x2A | 0x2D | 0x3A | 0x3E => &SANDY_BRIDGE,
        0x3C | 0x3D | 0x3F | 0x45..=0x47 | 0x4F | 0x56 => &HASWELL,
        0x4E | 0x5E | 0x8E | 0x9E | 0xA5 | 0xA6 => &SKYLAKE,
        0x55 => &SKYLAKE_SERVER,
        0x97 | 0x9A | 0xAA | 0xAC | 0xB7 | 0xBA | 0xBF => &ALDER_LAKE,
        _ => return None,
    })
}

/// Whether CPUID leaf 5 lists this sub state.
fn listed(substates: u32, hint: u32) -> bool {
    let level = (hint >> 4 & 0xF) + 1;
    level < 8 && substates >> (level * 4) & 0xF > hint & 0xF
}

impl Table {
    pub fn states(&self) -> &[State] {
        &self.states[..self.count]
    }

    fn add(&mut self, state: State) {
        if self.count < MAX_STATES {
            self.states[self.count] = state;
            self.count += 1;
        }
    }

    pub fn build(f: &Features, firmware: &[Option<Cst>]) -> Table {
        let mut table = Table { states: [HALT; MAX_STATES], count: 0 };
        if f.hypervisor || f.vendor == Vendor::Other {
            table.add(HALT);
            return table;
        }
        if f.monitor
            && f.vendor == Vendor::Intel
            && f.family == 6
            && let Some(known) = intel_model(f.model)
        {
            // C1 is there whether leaf 5 lists it or not
            known
                .iter()
                .filter(|s| matches!(s.entry, Entry::Mwait(h) if h == 0 || listed(f.substates, h)))
                .for_each(|s| table.add(*s));
        }
        if table.count == 0 {
            table.from_firmware(f, firmware);
        }
        // deeper states stop the APIC timer or the time stamp counter on processors that do not say otherwise
        if !f.deep_sleep_safe {
            table.count = 1;
        }
        table
    }

    /// C1 first, whatever `_CST` lists (its own C1 if it has a usable one), then its deeper states.
    fn from_firmware(&mut self, f: &Features, firmware: &[Option<Cst>]) {
        let usable = |state: &&Cst| match state.entry {
            Entry::Mwait(_) => f.monitor,
            // C3 through a port needs the bus masters stopped, which is not done
            Entry::Port(_) => state.kind == 2,
            Entry::Halt => state.kind == 1,
        };
        let described = |state: &Cst| {
            let name = ["C1", "C2", "C3"][usize::from(state.kind.clamp(1, 3) - 1)];
            let latency_us = state.latency_us.max(1);
            let residency_us = if state.kind == 1 { latency_us } else { latency_us.saturating_mul(2) };
            State { name, entry: state.entry, latency_us, residency_us }
        };
        let intel = f.monitor && f.vendor == Vendor::Intel;
        let fallback = if intel { mwait("C1", 0, 2, 2) } else { HALT };
        let first = firmware.iter().flatten().filter(usable).find(|s| s.kind == 1);
        self.add(first.map_or(fallback, described));
        firmware.iter().flatten().filter(usable).filter(|s| s.kind > 1).for_each(|s| self.add(described(s)));
    }

    /// The deepest state worth a sleep of `expected_us` that is quick enough to leave.
    pub fn choose(&self, expected_us: u32, quick: bool) -> usize {
        let fits = |s: &State| s.residency_us <= expected_us && (!quick || s.latency_us <= QUICK_US);
        self.states().iter().rposition(fits).unwrap_or(0)
    }
}

static TABLE: AtomicPtr<Table> = AtomicPtr::new(core::ptr::null_mut());

struct PerCpu {
    /// TSC at the start of the sleep, 0 while awake, and the state.
    since: AtomicU64,
    state: AtomicU32,
    /// How long it slept lately, in microseconds.
    expected: AtomicU32,
    usage: [AtomicU64; MAX_STATES],
    time: [AtomicU64; MAX_STATES],
}

#[repr(align(128))]
struct Line(PerCpu);

static CPUS: [Line; MAX_CPUS] = [const {
    Line(PerCpu {
        since: AtomicU64::new(0),
        state: AtomicU32::new(0),
        expected: AtomicU32::new(0),
        usage: [const { AtomicU64::new(0) }; MAX_STATES],
        time: [const { AtomicU64::new(0) }; MAX_STATES],
    })
}; MAX_CPUS];

pub fn init(f: &Features, firmware: Option<&([Option<Cst>; cst::MAX_STATES], usize)>) {
    let table = Table::build(f, firmware.map_or(&[], |c| &c.0[..c.1]));
    let names: alloc::vec::Vec<&str> = table.states().iter().map(|s| s.name).collect();
    if names.len() > 1 {
        println!("cpuidle: {}", names.join(" "));
    }
    TABLE.store(alloc::boxed::Box::leak(alloc::boxed::Box::new(table)), Ordering::Release);
}

pub fn table() -> Option<&'static Table> {
    // SAFETY: null, or the table `init` leaked, which nothing writes
    unsafe { TABLE.load(Ordering::Acquire).as_ref() }
}

/// (entries, microseconds) of one state on one CPU.
pub fn statistics(cpu: usize, state: usize) -> (u64, u64) {
    let c = &CPUS[cpu].0;
    let per_us = (cpu::tsc_per_second() / 1_000_000).max(1);
    (c.usage[state].load(Ordering::Relaxed), c.time[state].load(Ordering::Relaxed) / per_us)
}

/// Sleeps until the next interrupt; called by the idle thread in its loop, with interrupts on.
pub fn sleep(quick: bool) {
    let Some(table) = table() else { return cpu::halt() };
    cpu::cli();
    let n = task::this_cpu();
    let c = &CPUS[n].0;
    let chosen = table.choose(c.expected.load(Ordering::Relaxed), quick);
    c.state.store(chosen as u32, Ordering::Relaxed);
    c.since.store(cpu::rdtsc().max(1), Ordering::Relaxed);
    // SAFETY: STI takes effect after the next instruction, so no interrupt gets between it and the sleep; MONITOR
    // and MWAIT are only in the table where CPUID has them, and the port is the firmware's C-state register
    unsafe {
        match table.states()[chosen].entry {
            Entry::Halt => asm!("sti", "hlt", options(nostack)),
            Entry::Mwait(hint) => {
                // nothing writes the line: an interrupt ends the wait
                asm!("monitor", in("rax") &c.since as *const AtomicU64, in("ecx") 0, in("edx") 0, options(nostack));
                asm!("sti", "mwait", in("eax") hint, in("ecx") 0, options(nostack));
            }
            Entry::Port(port) => {
                cpu::inb(port);
                asm!("sti", options(nostack));
            }
        }
    }
}

/// An interrupt arrived on this CPU: if it was asleep, that sleep is over.
pub fn woke() {
    if table().is_none() {
        return;
    }
    let c = &CPUS[task::this_cpu()].0;
    let since = c.since.swap(0, Ordering::Relaxed);
    if since == 0 {
        return;
    }
    let slept = cpu::rdtsc().saturating_sub(since);
    let state = (c.state.load(Ordering::Relaxed) as usize).min(MAX_STATES - 1);
    c.usage[state].store(c.usage[state].load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    c.time[state].store(c.time[state].load(Ordering::Relaxed) + slept, Ordering::Relaxed);
    let micros = (slept / (cpu::tsc_per_second() / 1_000_000).max(1)).min(1_000_000) as u32;
    let expected = c.expected.load(Ordering::Relaxed);
    c.expected.store((expected * 3 + micros) / 4, Ordering::Relaxed);
}
