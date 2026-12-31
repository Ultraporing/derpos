//! Temperature, thermal throttling and energy: Intel's digital thermal sensors and RAPL counters, AMD's SMN
//! sensors (as Linux's k10temp) and RAPL.

use super::detect::{Features, Vendor};
use super::hw::Hw;

const THERM_STATUS: u32 = 0x19C;
const TEMPERATURE_TARGET: u32 = 0x1A2;
const PACKAGE_THERM_STATUS: u32 = 0x1B1;
/// THERM_STATUS: throttling now, and the sticky log of it; the power limit's two, one above another.
const HOT: u64 = 1 << 0;
const HOT_LOG: u64 = 1 << 1;
const LIMITED: u64 = 1 << 10;
const LIMITED_LOG: u64 = 1 << 11;
/// The sticky log bits (writing 0 clears one, writing 1 leaves it), only those the processor has: a 1 in a reserved
/// bit is refused. As Linux' therm_throt: status, PROCHOT, critical and the two thresholds; the power limit's with
/// PLN; the current and cross domain limits' with HWP, in the core's register.
fn logs(f: &Features, core: bool) -> u64 {
    let mut mask = 0x2AA;
    if f.power_limit_notice {
        mask |= 1 << 11;
    }
    if core && f.hwp {
        mask |= 1 << 13 | 1 << 15;
    }
    mask
}
const VALID: u64 = 1 << 31;

const INTEL_UNITS: u32 = 0x606;
const AMD_UNITS: u32 = 0xC001_0299;
const AMD_CORE_ENERGY: u32 = 0xC001_029A;
const AMD_PACKAGE_ENERGY: u32 = 0xC001_029B;
/// Intel's energy counters: package, cores, uncore (graphics), memory.
pub const DOMAINS: [(&str, u32); 4] = [("package-0", 0x611), ("core", 0x639), ("uncore", 0x641), ("dram", 0x619)];
/// Server processors whose memory counter has a unit of its own, 1/2^16 J.
const FIXED_DRAM_UNIT: [u32; 7] = [0x3F, 0x4F, 0x55, 0x57, 0x6A, 0x6C, 0x8F];

/// One processor's (or, for the package, the chip's) temperature and throttling.
#[derive(Clone, Copy, Default, Debug)]
pub struct Thermal {
    /// Thousandths of a degree Celsius.
    pub temperature: Option<i32>,
    /// The temperature the processor throttles at.
    pub limit: Option<i32>,
    pub throttling: bool,
    pub power_limited: bool,
    /// How often a sample found that it had throttled, since boot.
    pub throttle_events: u32,
    pub power_limit_events: u32,
}

impl Thermal {
    /// Reads one of Intel's two status registers and clears what it logged.
    fn intel_status(&mut self, hw: &mut impl Hw, f: &Features, register: u32, tjmax: i32, core: bool) {
        let Some(status) = hw.read(register) else { return };
        let reading = (status >> 16 & 0x7F) as i32;
        // the package register has no valid bit
        self.temperature = (!core || status & VALID != 0).then(|| (tjmax - reading) * 1000);
        self.limit = Some(tjmax * 1000);
        self.throttling = status & HOT != 0;
        let mut clear = 0;
        if status & HOT_LOG != 0 {
            self.throttle_events = self.throttle_events.wrapping_add(1);
            clear |= HOT_LOG;
        }
        if f.power_limit_notice {
            self.power_limited = status & LIMITED != 0;
            if status & LIMITED_LOG != 0 {
                self.power_limit_events = self.power_limit_events.wrapping_add(1);
                clear |= LIMITED_LOG;
            }
        }
        if clear != 0 {
            hw.write(register, logs(f, core) & !clear);
        }
    }

    pub fn intel_core(&mut self, hw: &mut impl Hw, f: &Features) {
        if f.thermal_sensor {
            let tjmax = tjmax(hw);
            self.intel_status(hw, f, THERM_STATUS, tjmax, true);
        }
    }

    pub fn intel_package(&mut self, hw: &mut impl Hw, f: &Features) {
        if f.package_thermal {
            let tjmax = tjmax(hw);
            self.intel_status(hw, f, PACKAGE_THERM_STATUS, tjmax, false);
        }
    }
}

/// The maximum junction temperature; 100 where the register does not say something sensible.
fn tjmax(hw: &mut impl Hw) -> i32 {
    let value = hw.read(TEMPERATURE_TARGET).map_or(0, |v| (v >> 16 & 0xFF) as i32);
    if (60..=130).contains(&value) { value } else { 100 }
}

/// AMD's temperatures: the control value Tctl, what it stands above the die's (Tdie = Tctl - offset) and each
/// core complex die's.
#[derive(Clone, Copy, Default, Debug)]
pub struct AmdTemperature {
    pub control: Option<i32>,
    pub offset: i32,
    pub dies: [Option<i32>; 8],
}

/// What k10temp's table of processor names takes off Tctl, in thousandths.
pub fn tctl_offset(name: &str) -> i32 {
    [
        ("AMD Ryzen 5 1600X", 20),
        ("AMD Ryzen 7 1700X", 20),
        ("AMD Ryzen 7 1800X", 20),
        ("AMD Ryzen 7 2700X", 10),
        ("AMD Ryzen Threadripper 19", 27),
        ("AMD Ryzen Threadripper 29", 27),
    ]
    .iter()
    .find(|(part, _)| name.contains(part))
    .map_or(0, |(_, degrees)| degrees * 1000)
}

/// SMN_THM_TCON_CUR_TMP in eighths of a degree, shifted up if the range or Tj select bits say so.
pub fn tctl(value: u32) -> i32 {
    let shifted = value & 1 << 19 != 0 || value & 0x3_0000 == 0x3_0000;
    (value >> 21) as i32 * 125 - if shifted { 49_000 } else { 0 }
}

/// Where the dies' sensors are (from 0x59800 on), and how many there may be; Linux's table.
fn dies(family: u32, model: u32) -> Option<(u32, usize)> {
    match (family, model) {
        (0x17, 0x31 | 0x60 | 0x68 | 0x71) => Some((0x5_9954, 8)),
        (0x19, 0x00 | 0x01 | 0x08 | 0x21 | 0x50) => Some((0x5_9954, 8)),
        (0x19, 0x10..=0x1F | 0x60..=0x7F | 0xA0..=0xAF) => Some((0x5_9B08, 8)),
        (0x1A, 0x40..=0x4F) => Some((0x5_9B08, 8)),
        _ => None,
    }
}

impl AmdTemperature {
    pub fn read(hw: &mut impl Hw, f: &Features, offset: i32) -> AmdTemperature {
        let mut t = AmdTemperature { offset, ..AmdTemperature::default() };
        match f.family {
            0x17..=0x1A => {
                t.control = hw.smn(0x5_9800).map(tctl);
                if let Some((base, count)) = dies(f.family, f.model) {
                    for (i, die) in t.dies.iter_mut().take(count).enumerate() {
                        let value = hw.smn(base + 4 * i as u32).filter(|v| v & 1 << 11 != 0);
                        *die = value.map(|v| (v & 0x7FF) as i32 * 125 - 49_000);
                    }
                }
            }
            0x10..=0x16 if hw.pci_read(0x18, 3, 0) & 0xFFFF == 0x1022 => {
                let value = hw.pci_read(0x18, 3, 0xA4);
                t.control = Some((value >> 21) as i32 * 125);
            }
            _ => {}
        }
        t
    }
}

/// An energy counter of 32 bits that wraps, added up; the power is what it rose by between two samples.
#[derive(Clone, Copy, Default, Debug)]
pub struct Energy {
    last: Option<u32>,
    pub microjoules: u64,
    pub milliwatts: u32,
    /// The counter ever said something.
    pub present: bool,
}

impl Energy {
    /// `unit` is the exponent: one count is 1/2^unit J. `elapsed_us` since the last sample.
    pub fn add(&mut self, raw: u32, unit: u32, elapsed_us: u64) {
        self.present |= raw != 0;
        if let Some(last) = self.last.replace(raw) {
            let gained = (u64::from(raw.wrapping_sub(last)) * 1_000_000) >> unit;
            self.microjoules = self.microjoules.wrapping_add(gained);
            if elapsed_us > 0 {
                self.milliwatts = (gained.saturating_mul(1000) / elapsed_us).min(u64::from(u32::MAX)) as u32;
            }
        }
    }
}

/// The package's (and, on AMD, one core's) energy counters.
#[derive(Clone, Copy, Default, Debug)]
pub struct Rapl {
    pub domains: [Energy; 4],
}

impl Rapl {
    /// The energy unit, or None if there are no counters.
    fn unit(hw: &mut impl Hw, f: &Features) -> Option<u32> {
        if !f.rapl {
            return None;
        }
        let register = if f.vendor == Vendor::Intel { INTEL_UNITS } else { AMD_UNITS };
        hw.read(register).map(|v| (v >> 8 & 0x1F) as u32).filter(|&u| u != 0)
    }

    /// `package`: this processor reads the chip's counters; `core`: it reads its core's (AMD).
    pub fn sample(&mut self, hw: &mut impl Hw, f: &Features, package: bool, core: bool, elapsed_us: u64) {
        let Some(unit) = Rapl::unit(hw, f) else { return };
        let mut take = |hw: &mut dyn FnMut() -> Option<u64>, domain: usize, unit| {
            if let Some(raw) = hw() {
                self.domains[domain].add(raw as u32, unit, elapsed_us);
            }
        };
        match f.vendor {
            Vendor::Intel if package => {
                for (i, (_, register)) in DOMAINS.iter().enumerate() {
                    let own = if i == 3 && FIXED_DRAM_UNIT.contains(&f.model) { 16 } else { unit };
                    take(&mut || hw.read(*register), i, own);
                }
            }
            Vendor::Amd => {
                if package {
                    take(&mut || hw.read(AMD_PACKAGE_ENERGY), 0, unit);
                }
                if core {
                    take(&mut || hw.read(AMD_CORE_ENERGY), 1, unit);
                }
            }
            _ => {}
        }
    }
}
