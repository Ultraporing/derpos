//! What the processor offers for power management, from CPUID alone. Under a hypervisor and on processors that are
//! neither Intel's nor AMD's, nothing is offered: then no model specific register is ever touched.

use super::hw::Hw;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Vendor {
    Intel,
    Amd,
    #[default]
    Other,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Features {
    pub vendor: Vendor,
    pub family: u32,
    pub model: u32,
    pub hypervisor: bool,
    /// MONITOR and MWAIT.
    pub monitor: bool,
    /// MWAIT's sub states per C-state (CPUID leaf 5 EDX), four bits each from C0.
    pub substates: u32,
    /// The APIC timer runs on in deep C-states, and so does the TSC at its constant rate.
    pub deep_sleep_safe: bool,
    /// APERF and MPERF.
    pub effective_frequency: bool,
    // Intel
    pub thermal_sensor: bool,
    pub package_thermal: bool,
    pub power_limit_notice: bool,
    pub hwp: bool,
    /// HWP has an energy/performance preference in its request.
    pub epp: bool,
    /// IA32_ENERGY_PERF_BIAS.
    pub epb: bool,
    /// Enhanced SpeedStep: ratios set through IA32_PERF_CTL.
    pub eist: bool,
    // AMD
    /// Core performance boost can be switched off.
    pub boost_control: bool,
    pub cppc: bool,
    /// The P-state registers of family 0x10 and later.
    pub hw_pstate: bool,
    /// The energy counters.
    pub rapl: bool,
}

pub fn detect(hw: &mut impl Hw) -> Features {
    let [max, ebx, ecx, edx] = hw.cpuid(0, 0);
    let vendor = match [ebx, edx, ecx].map(u32::to_le_bytes).as_flattened() {
        b"GenuineIntel" => Vendor::Intel,
        b"AuthenticAMD" | b"HygonGenuine" => Vendor::Amd,
        _ => Vendor::Other,
    };
    let [eax, _, ecx, edx] = hw.cpuid(1, 0);
    let (base_family, mut model) = (eax >> 8 & 0xF, eax >> 4 & 0xF);
    if base_family == 6 || base_family == 15 {
        model |= (eax >> 16 & 0xF) << 4;
    }
    let family = if base_family == 15 { base_family + (eax >> 20 & 0xFF) } else { base_family };
    let mut f = Features { vendor, family, model, hypervisor: ecx >> 31 != 0, ..Features::default() };
    if vendor == Vendor::Other || f.hypervisor {
        return f;
    }
    let extended = hw.cpuid(0x8000_0000, 0)[0];
    let high = |hw: &mut dyn FnMut(u32) -> [u32; 4], leaf| if extended >= leaf { hw(leaf) } else { [0; 4] };
    let mut ask = |leaf| hw.cpuid(leaf, 0);
    let seven = high(&mut ask, 0x8000_0007)[3];
    let eight = high(&mut ask, 0x8000_0008)[1];
    f.monitor = ecx >> 3 & 1 != 0 && max >= 5;
    if f.monitor {
        let [_, _, extensions, substates] = hw.cpuid(5, 0);
        // without the extensions EDX says nothing
        f.substates = if extensions & 1 != 0 { substates } else { 0 };
    }
    let six = if max >= 6 { hw.cpuid(6, 0) } else { [0; 4] };
    let (power, effective) = (six[0], six[2]);
    let always_running_timer = power >> 2 & 1 != 0;
    f.deep_sleep_safe = always_running_timer && seven >> 8 & 1 != 0;
    f.effective_frequency = effective & 1 != 0;
    match vendor {
        Vendor::Intel => {
            f.thermal_sensor = power & 1 != 0;
            f.package_thermal = power >> 6 & 1 != 0;
            f.power_limit_notice = power >> 4 & 1 != 0;
            f.hwp = power >> 7 & 1 != 0;
            f.epp = power >> 10 & 1 != 0;
            f.epb = effective >> 3 & 1 != 0;
            f.eist = edx >> 5 & 1 != 0 && ecx >> 7 & 1 != 0;
            // the energy counters have no CPUID bit: from Sandy Bridge on, and every read is guarded
            f.rapl = family == 6 && model >= 0x2A;
        }
        Vendor::Amd => {
            f.boost_control = seven >> 9 & 1 != 0 && family >= 0x10;
            f.hw_pstate = seven >> 7 & 1 != 0 && family >= 0x10;
            f.cppc = eight >> 27 & 1 != 0 && family >= 0x17;
            f.rapl = seven >> 14 & 1 != 0;
        }
        Vendor::Other => {}
    }
    f
}
