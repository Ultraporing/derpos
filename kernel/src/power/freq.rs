//! Frequency control, per processor: Intel's hardware P-states (HWP) or SpeedStep ratios, AMD's CPPC or P-states,
//! and turbo/boost. All of it in "performance levels" of the driver, with their frequency in kHz.

use super::detect::{Features, Vendor};
use super::hw::Hw;

const PERF_STATUS: u32 = 0x198;
const PERF_CTL: u32 = 0x199;
const MISC_ENABLE: u32 = 0x1A0;
const PLATFORM_INFO: u32 = 0xCE;
const TURBO_RATIO_LIMIT: u32 = 0x1AD;
const ENERGY_PERF_BIAS: u32 = 0x1B0;
const PM_ENABLE: u32 = 0x770;
const HWP_CAPABILITIES: u32 = 0x771;
const HWP_REQUEST: u32 = 0x774;

const HWCR: u32 = 0xC001_0015;
/// HWCR: core performance boost off.
const BOOST_OFF: u64 = 1 << 25;
const PSTATE_LIMIT: u32 = 0xC001_0061;
const PSTATE_CONTROL: u32 = 0xC001_0062;
const PSTATE_STATUS: u32 = 0xC001_0063;
const PSTATE_0: u32 = 0xC001_0064;
const CPPC_CAP1: u32 = 0xC001_02B0;
const CPPC_ENABLE: u32 = 0xC001_02B1;
const CPPC_REQUEST: u32 = 0xC001_02B3;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Profile {
    Performance,
    #[default]
    Balanced,
    Powersave,
}

impl Profile {
    pub const ALL: [(Profile, &str); 3] =
        [(Profile::Performance, "performance"), (Profile::Balanced, "balanced"), (Profile::Powersave, "powersave")];

    pub fn name(self) -> &'static str {
        Profile::ALL[self as usize].1
    }

    pub fn find(name: &str) -> Option<Profile> {
        Profile::ALL.iter().find(|p| p.1 == name).map(|p| p.0)
    }

    /// HWP's and CPPC's energy/performance preference, with Linux's values.
    fn preference(self) -> u64 {
        match self {
            Profile::Performance => 0,
            Profile::Balanced => 0x80,
            Profile::Powersave => 0xFF,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Driver {
    #[default]
    None,
    /// Intel: the processor chooses within what HWP_REQUEST allows.
    Hwp,
    /// Intel: ratios, chosen here.
    SpeedStep,
    AmdCppc,
    /// AMD: P-states, chosen here.
    AmdPstate,
}

impl Driver {
    /// The name Linux's driver of the same kind has in `scaling_driver`.
    pub fn name(self) -> &'static str {
        match self {
            Driver::None => "none",
            Driver::Hwp => "intel_pstate",
            Driver::SpeedStep => "intel_cpufreq",
            Driver::AmdCppc => "amd-pstate-epp",
            Driver::AmdPstate => "acpi-cpufreq",
        }
    }

    /// The processor does not choose its frequency by itself: the load decides here.
    pub fn needs_load(self) -> bool {
        matches!(self, Driver::SpeedStep | Driver::AmdPstate)
    }
}

/// What one processor can do. Levels are ratios (Intel), CPPC performance values or, for AMD's P-states, the
/// P-state's number counted from the slowest (so that more is faster everywhere).
#[derive(Clone, Copy, Default, Debug)]
pub struct Scaling {
    pub driver: Driver,
    pub lowest: u32,
    /// The highest level without turbo.
    pub nominal: u32,
    pub highest: u32,
    pub lowest_khz: u32,
    pub nominal_khz: u32,
    pub highest_khz: u32,
    /// The firmware allows turbo/boost; without, `highest` is `nominal` and the switch stays as it is.
    pub turbo: bool,
    /// AMD: the lowest level that still saves energy, and the P-state number of level 0.
    nonlinear: u32,
    slowest_pstate: u32,
}

/// The core clock of an AMD P-state definition in kHz, from the family's BKDG or PPR; 0 where DerpOS does not know
/// the encoding (families 12h and 14h count in their own way).
pub fn pstate_khz(family: u32, definition: u64) -> u32 {
    if definition >> 63 == 0 {
        return 0;
    }
    // before family 17h: CpuFid in bits 0-5, CpuDid in bits 6-8
    let old = |base: u32| {
        let (fid, did) = ((definition & 0x3F) as u32, (definition >> 6 & 7) as u32);
        if did > 4 { 0 } else { ((fid + base) * 100_000) >> did }
    };
    match family {
        0x10 | 0x15 | 0x16 => old(0x10),
        0x11 => old(8),
        0x17..=0x19 => {
            let (fid, did) = ((definition & 0xFF) as u32, (definition >> 8 & 0x3F) as u32);
            if did == 0 { 0 } else { fid * 200_000 / did }
        }
        0x1A => (definition & 0xFFF) as u32 * 5_000,
        _ => 0,
    }
}

/// Whether the firmware switched turbo/boost off, which DerpOS then leaves so (as Linux). Read before DerpOS sets
/// anything: AMD's switch is the register DerpOS uses itself.
pub fn firmware_boost_off(hw: &mut impl Hw, f: &Features) -> bool {
    match f.vendor {
        Vendor::Intel if f.hwp || f.eist => hw.read(MISC_ENABLE).is_some_and(|v| v >> 38 & 1 != 0),
        Vendor::Amd if f.boost_control => hw.read(HWCR).is_some_and(|v| v & BOOST_OFF != 0),
        _ => false,
    }
}

/// The governor Linux would show for a profile: HWP and CPPC have two, the preference tells the profiles apart.
pub fn governor(driver: Driver, profile: Profile) -> &'static str {
    match profile {
        Profile::Performance => "performance",
        Profile::Balanced if driver.needs_load() => "ondemand",
        _ => "powersave",
    }
}

/// The profile after a program wrote `value` as the governor; writing back what it reads changes nothing.
pub fn written_governor(driver: Driver, current: Profile, value: &str) -> Option<Profile> {
    match value {
        _ if value == governor(driver, current) => Some(current),
        "performance" => Some(Profile::Performance),
        "ondemand" if driver.needs_load() => Some(Profile::Balanced),
        "powersave" if driver.needs_load() => Some(Profile::Powersave),
        "powersave" => Some(Profile::Balanced),
        _ => None,
    }
}

fn byte(value: u64, at: u32) -> u32 {
    (value >> at & 0xFF) as u32
}

impl Scaling {
    /// Looks at what there is; `tsc_khz` is the rate of the time stamp counter, the nominal frequency.
    pub fn probe(hw: &mut impl Hw, f: &Features, tsc_khz: u32, boost_off: bool) -> Scaling {
        let mut found = match f.vendor {
            Vendor::Intel if f.hwp => Scaling::hwp(hw, f),
            Vendor::Intel if f.eist => Scaling::speedstep(hw),
            Vendor::Amd if f.cppc => Scaling::cppc(hw, tsc_khz),
            Vendor::Amd if f.hw_pstate => Scaling::amd_pstate(hw, f),
            _ => None,
        }
        .unwrap_or_default();
        found.turbo = !boost_off;
        if boost_off {
            (found.highest, found.highest_khz) = (found.nominal, found.nominal_khz);
        }
        found
    }

    fn ratios(driver: Driver, lowest: u32, nominal: u32, highest: u32) -> Option<Scaling> {
        if lowest == 0 || highest < lowest {
            return None;
        }
        let nominal = if nominal < lowest || nominal > highest { highest } else { nominal };
        let khz = |ratio: u32| ratio * 100_000;
        Some(Scaling {
            driver,
            lowest,
            nominal,
            highest,
            lowest_khz: khz(lowest),
            nominal_khz: khz(nominal),
            highest_khz: khz(highest),
            turbo: false,
            nonlinear: lowest,
            slowest_pstate: 0,
        })
    }

    fn hwp(hw: &mut impl Hw, f: &Features) -> Option<Scaling> {
        // once on it stays on until a reset
        if hw.read(PM_ENABLE)? & 1 == 0 && !hw.write(PM_ENABLE, 1) {
            return Scaling::speedstep(hw).filter(|_| f.eist);
        }
        let caps = hw.read(HWP_CAPABILITIES)?;
        Scaling::ratios(Driver::Hwp, byte(caps, 24).max(1), byte(caps, 8), byte(caps, 0))
    }

    fn speedstep(hw: &mut impl Hw) -> Option<Scaling> {
        let info = hw.read(PLATFORM_INFO)?;
        let nominal = byte(info, 8);
        let turbo = hw.read(TURBO_RATIO_LIMIT).map_or(0, |v| byte(v, 0));
        Scaling::ratios(Driver::SpeedStep, byte(info, 40), nominal, turbo.max(nominal))
    }

    fn cppc(hw: &mut impl Hw, tsc_khz: u32) -> Option<Scaling> {
        if hw.read(CPPC_ENABLE)? & 1 == 0 && !hw.write(CPPC_ENABLE, 1) {
            return None;
        }
        let caps = hw.read(CPPC_CAP1)?;
        let (lowest, nonlinear) = (byte(caps, 0), byte(caps, 8));
        let (nominal, highest) = (byte(caps, 16), byte(caps, 24));
        if nominal == 0 || highest < nominal || lowest > nominal {
            return None;
        }
        let khz = |level: u32| (u64::from(level) * u64::from(tsc_khz) / u64::from(nominal)) as u32;
        Some(Scaling {
            driver: Driver::AmdCppc,
            lowest,
            nominal,
            highest,
            lowest_khz: khz(lowest),
            nominal_khz: tsc_khz,
            highest_khz: khz(highest),
            turbo: false,
            nonlinear: nonlinear.clamp(lowest, nominal),
            slowest_pstate: 0,
        })
    }

    fn amd_pstate(hw: &mut impl Hw, f: &Features) -> Option<Scaling> {
        // P0 is the fastest; CurPstateLimit only says how far down a limit holds it at this moment
        let slowest = (hw.read(PSTATE_LIMIT)? >> 4 & 7) as u32;
        if slowest == 0 {
            return None;
        }
        let mut khz = |p: u32| hw.read(PSTATE_0 + p).map_or(0, |d| pstate_khz(f.family, d));
        let (top, bottom) = (khz(0), khz(slowest));
        Some(Scaling {
            driver: Driver::AmdPstate,
            lowest: 0,
            nominal: slowest,
            highest: slowest,
            lowest_khz: bottom,
            nominal_khz: top,
            highest_khz: top,
            turbo: false,
            nonlinear: 0,
            slowest_pstate: slowest,
        })
    }

    /// The limit with turbo on or off.
    pub fn ceiling(&self, boost: bool) -> u32 {
        if boost { self.highest } else { self.nominal }
    }

    /// Sets the profile. `target` is the level the load asks for, for the drivers that need it.
    pub fn apply(&self, hw: &mut impl Hw, f: &Features, profile: Profile, boost: bool, target: u32) {
        let max = self.ceiling(boost);
        if f.boost_control
            && self.turbo
            && let Some(value) = hw.read(HWCR)
        {
            let wanted = if boost { value & !BOOST_OFF } else { value | BOOST_OFF };
            if wanted != value {
                hw.write(HWCR, wanted);
            }
        }
        match self.driver {
            Driver::None => {}
            Driver::Hwp => self.apply_hwp(hw, f, profile, max),
            Driver::SpeedStep => {
                let level = self.level(profile, boost, target);
                if let Some(old) = hw.read(PERF_CTL) {
                    hw.write(PERF_CTL, old & !0xFF00 | u64::from(level) << 8);
                }
                bias(hw, f, profile);
            }
            Driver::AmdCppc => {
                let min = match profile {
                    Profile::Performance => self.nominal,
                    Profile::Balanced => self.nonlinear,
                    Profile::Powersave => self.lowest,
                };
                let request = u64::from(max) | u64::from(min) << 8 | profile.preference() << 24;
                hw.write(CPPC_REQUEST, request);
            }
            Driver::AmdPstate => {
                let level = self.level(profile, boost, target);
                hw.write(PSTATE_CONTROL, u64::from(self.slowest_pstate - level));
            }
        }
    }

    /// What the chosen-here drivers run at.
    fn level(&self, profile: Profile, boost: bool, target: u32) -> u32 {
        match profile {
            Profile::Performance => self.ceiling(boost),
            Profile::Balanced => target.clamp(self.lowest, self.ceiling(boost)),
            Profile::Powersave => self.lowest,
        }
    }

    fn apply_hwp(&self, hw: &mut impl Hw, f: &Features, profile: Profile, max: u32) {
        let Some(old) = hw.read(HWP_REQUEST) else { return };
        let min = if profile == Profile::Performance { max } else { self.lowest };
        // minimum, maximum, desired (0: the processor chooses) and the preference; the rest stays
        let mut request = old & !0xFF_FFFF | u64::from(min) | u64::from(max) << 8;
        if f.epp {
            request = request & !0xFF00_0000 | profile.preference() << 24;
        } else {
            bias(hw, f, profile);
        }
        // bit 42: use the package's request instead of this one
        hw.write(HWP_REQUEST, request & !(1 << 42));
    }

    /// The level for a load of `busy` out of `all` ticks, as Linux's ondemand governor: the top from 80 % on.
    pub fn on_demand(&self, boost: bool, busy: u32, all: u32) -> u32 {
        let max = self.ceiling(boost);
        if all == 0 || busy * 5 >= all * 4 {
            return max;
        }
        self.lowest + ((max - self.lowest) * busy * 5 / 4) / all
    }

    /// The frequency the registers say the processor runs at, where APERF/MPERF are not there.
    pub fn current_khz(&self, hw: &mut impl Hw, f: &Features) -> u32 {
        match self.driver {
            Driver::Hwp | Driver::SpeedStep => hw.read(PERF_STATUS).map_or(0, |v| byte(v, 8) * 100_000),
            Driver::AmdPstate => hw
                .read(PSTATE_STATUS)
                .and_then(|p| hw.read(PSTATE_0 + (p & 7) as u32))
                .map_or(0, |d| pstate_khz(f.family, d)),
            _ => 0,
        }
    }
}

fn bias(hw: &mut impl Hw, f: &Features, profile: Profile) {
    if f.epb
        && let Some(old) = hw.read(ENERGY_PERF_BIAS)
    {
        let value = match profile {
            Profile::Performance => 0,
            Profile::Balanced => 6,
            Profile::Powersave => 15,
        };
        hw.write(ENERGY_PERF_BIAS, old & !0xF | value);
    }
}
