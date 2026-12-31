//! Power: idle states (`idle`), frequency and turbo (`freq`), temperature, throttling and energy (`sensors`). Every
//! processor looks after its own registers from its timer interrupt; what it found is read by the `power` command and
//! by Linux programs under `/sys` and `/proc`. docs/power.md.

pub mod cst;
pub mod detect;
mod fake;
pub mod freq;
mod hw;
pub mod idle;
mod selftest;
pub mod sensors;

pub use detect::{Features, Vendor};
pub use freq::{Driver, Profile, Scaling};
pub use selftest::selftest;

use crate::sync::Lock;
use crate::task::{self, MAX_CPUS};
use crate::{acpi, cpu};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use hw::{Hw, Real};
use sensors::{AmdTemperature, Rapl, Thermal};

/// Ticks (10 ms) between two samples of the sensors, and between two looks at the load.
const SAMPLE_TICKS: u64 = 100;
const LOAD_TICKS: u64 = 10;

/// What one processor found and set.
#[derive(Clone, Copy, Default)]
pub struct Processor {
    pub features: Features,
    pub scaling: Scaling,
    /// The frequency it ran at between the last two samples (while awake, where APERF/MPERF say it).
    pub khz: u32,
    pub core: Thermal,
    /// The package's sensors and counters, on the first processor only.
    pub package: Thermal,
    pub amd: AmdTemperature,
    pub rapl: Rapl,
    generation: u32,
    offset: i32,
    ticks: u64,
    counters: (u64, u64),
    sampled: u64,
    load: (u64, u64),
    target: u32,
}

static CPUS: [Lock<Option<Processor>>; MAX_CPUS] = [const { Lock::new(None) }; MAX_CPUS];
/// The profile in the low byte, boost in bit 8; `GENERATION` counts the changes.
static WANTED: AtomicU32 = AtomicU32::new(Profile::Balanced as u32 | 1 << 8);
static GENERATION: AtomicU32 = AtomicU32::new(1);
static READY: AtomicBool = AtomicBool::new(false);
static FIRMWARE_BOOST_OFF: AtomicBool = AtomicBool::new(false);

pub fn wanted() -> (Profile, bool) {
    let value = WANTED.load(Ordering::Relaxed);
    (Profile::ALL[(value & 0xFF) as usize % 3].0, value >> 8 & 1 != 0)
}

/// Every processor follows at its next timer tick.
pub fn set(profile: Profile, boost: bool) {
    let value = profile as u32 | u32::from(boost) << 8;
    if WANTED.swap(value, Ordering::Relaxed) != value {
        GENERATION.fetch_add(1, Ordering::Release);
    }
}

/// What processor `n` has, once it has had its first tick.
pub fn processor(n: usize) -> Option<Processor> {
    *CPUS.get(n)?.lock()
}

/// On the boot processor, after the others have started.
pub fn init() {
    let features = detect::detect(&mut Real);
    idle::init(&features, acpi::info().and_then(|a| a.cst.as_ref()));
    // before any processor sets something
    FIRMWARE_BOOST_OFF.store(freq::firmware_boost_off(&mut Real, &features), Ordering::Relaxed);
    READY.store(true, Ordering::Release);
}

/// The idle thread's loop body.
pub fn idle() {
    idle::sleep(wanted().0 == Profile::Performance);
}

/// Every interrupt, first thing.
pub fn woke() {
    idle::woke();
}

/// The timer interrupt of the running processor; interrupts are off.
pub fn tick() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let n = task::this_cpu();
    let mut slot = CPUS[n].lock();
    let fresh = slot.is_none();
    let p = slot.get_or_insert_with(|| Processor::new(&mut Real, FIRMWARE_BOOST_OFF.load(Ordering::Relaxed)));
    let generation = GENERATION.load(Ordering::Acquire);
    let (profile, boost) = wanted();
    p.ticks += 1;
    let mut apply = fresh || p.generation != generation;
    if p.scaling.driver.needs_load() && profile == Profile::Balanced && p.ticks % LOAD_TICKS == 0 {
        let (busy, idle) = task::ticks_of(n);
        let (ran, slept) = (busy - p.load.0, idle - p.load.1);
        p.load = (busy, idle);
        let target = p.scaling.on_demand(boost, ran as u32, (ran + slept) as u32);
        apply |= target != p.target;
        p.target = target;
    }
    if apply {
        p.generation = generation;
        p.scaling.apply(&mut Real, &p.features, profile, boost, p.target);
    }
    // not all processors in the same tick
    if fresh || (p.ticks + n as u64) % SAMPLE_TICKS == 0 {
        p.sample(&mut Real, n == 0, first_thread(n), cpu::rdtsc(), cpu::tsc_per_second());
    }
}

/// Whether CPU `n` is the first hardware thread of its core (AMD counts energy per core).
fn first_thread(n: usize) -> bool {
    let threads = (Real.cpuid(0x8000_001E, 0)[1] >> 8 & 0xFF) + 1;
    task::apic_of(n).is_multiple_of(threads)
}

impl Processor {
    pub(crate) fn new(hw: &mut impl Hw, boost_off: bool) -> Processor {
        let features = detect::detect(hw);
        let tsc_khz = (cpu::tsc_per_second() / 1000) as u32;
        let scaling = Scaling::probe(hw, &features, tsc_khz, boost_off);
        let mut name = [0u8; 48];
        if features.vendor == Vendor::Amd {
            for (leaf, part) in (0x8000_0002..).zip(name.chunks_exact_mut(16)) {
                let words = hw.cpuid(leaf, 0);
                part.copy_from_slice(words.map(u32::to_le_bytes).as_flattened());
            }
        }
        let offset = sensors::tctl_offset(core::str::from_utf8(&name).unwrap_or(""));
        Processor { features, scaling, offset, target: scaling.nominal, ..Processor::default() }
    }

    /// `package`: the chip's sensors are read here; `core`: this thread reads its core's energy. `tsc` now.
    pub(crate) fn sample(&mut self, hw: &mut impl Hw, package: bool, core: bool, tsc: u64, per_second: u64) {
        let f = self.features;
        let elapsed = tsc.saturating_sub(self.sampled);
        let elapsed_us = if self.sampled == 0 { 0 } else { elapsed / (per_second / 1_000_000).max(1) };
        self.sampled = tsc;
        self.khz = match f.effective_frequency.then(|| hw.read(0xE7).zip(hw.read(0xE8))).flatten() {
            Some((mperf, aperf)) => {
                let (m, a) = (mperf.wrapping_sub(self.counters.0), aperf.wrapping_sub(self.counters.1));
                self.counters = (mperf, aperf);
                // MPERF counts at the time stamp counter's rate
                if m == 0 { 0 } else { (u128::from(per_second / 1000) * u128::from(a) / u128::from(m)) as u32 }
            }
            None => self.scaling.current_khz(hw, &f),
        };
        match f.vendor {
            Vendor::Intel => {
                self.core.intel_core(hw, &f);
                if package {
                    self.package.intel_package(hw, &f);
                }
            }
            Vendor::Amd if package && !f.hypervisor => {
                self.amd = AmdTemperature::read(hw, &f, self.offset);
                self.package.temperature = self.amd.control.map(|t| t - self.offset);
            }
            _ => {}
        }
        self.rapl.sample(hw, &f, package, core && f.vendor == Vendor::Amd, elapsed_us);
    }
}
