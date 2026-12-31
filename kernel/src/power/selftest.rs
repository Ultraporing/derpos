//! The power code on made up processors: QEMU has none of these registers.

use super::cst::{self, Entry};
use super::detect::{Vendor, detect};
use super::fake::Fake;
use super::freq::{Driver, Profile, Scaling, firmware_boost_off, governor, pstate_khz, written_governor};
use super::idle::Table;
use super::sensors::{Energy, tctl, tctl_offset};
use super::{Features, Processor};

const INTEL: &[u8; 12] = b"GenuineIntel";
const AMD: &[u8; 12] = b"AuthenticAMD";
const SECOND: u64 = 1_000_000_000;

pub fn selftest() -> [(&'static str, bool); 9] {
    [
        ("power: hypervisors and unknown processors: no register is touched", untouched()),
        ("power: Intel HWP, SpeedStep, turbo and the on demand load steps", intel_frequency()),
        ("power: AMD CPPC, P-states and boost", amd_frequency()),
        ("power: Intel temperature, throttle log and RAPL counters", intel_sensors()),
        ("power: AMD SMN temperatures and energy", amd_sensors()),
        ("power: idle states by model, firmware and what the timer allows", idle_states()),
        ("power: turbo/boost the firmware switched off stays off", firmware_boost()),
        ("power: a governor written back keeps the profile", governors()),
        ("power: _CST packages of the firmware, truncated and hostile ones", cst_packages()),
    ]
}

/// A processor that claims everything, but runs under a hypervisor or is nobody's.
fn untouched() -> bool {
    let all = [(5, [0, 0, 1, !0]), (6, [!0, 0, !0, 0]), (0x8000_0007, [!0; 4]), (0x8000_0008, [0, !0, 0, 0])];
    [(INTEL, true), (AMD, true), (b"CentaurHauls", false)].iter().all(|&(vendor, hypervisor)| {
        let one = (1, [0x0009_06E0, 0, u32::from(hypervisor) << 31 | !(1 << 31), !0]);
        let mut leaves = all.to_vec();
        leaves.push(one);
        let mut fake = Fake::new(vendor, 6, 0x9E, &leaves);
        let mut p = Processor::new(&mut fake, false);
        p.sample(&mut fake, true, true, SECOND, SECOND);
        for (profile, _) in Profile::ALL {
            p.scaling.apply(&mut fake, &p.features, profile, false, 10);
        }
        fake.accesses == 0 && p.scaling.driver == Driver::None && Table::build(&p.features, &[]).states().len() == 1
    })
}

/// A desktop Core of the Skylake family with HWP (`hwp`) or only SpeedStep.
fn intel(hwp: bool) -> Fake {
    let power = 1 | 1 << 1 | 1 << 2 | 1 << 4 | 1 << 6 | if hwp { 1 << 7 | 1 << 10 } else { 0 };
    let leaves = [
        (1, [0x0009_06E0, 0, 1 << 3 | 1 << 7, 1 << 5]),
        (5, [64, 64, 3, 0x0014_2120]),
        (6, [power, 0, 1 | 1 << 3, 0]),
        (0x8000_0007, [0, 0, 0, 1 << 8]),
    ];
    let mut fake = Fake::new(INTEL, 6, 0x9E, &leaves);
    for (msr, value) in [
        (0xCE, 36 << 8 | 8u64 << 40),
        (0x1AD, 50),
        (0x1A0, 0),
        (0x198, 36 << 8),
        (0x199, 0),
        (0x1B0, 6),
        (0x1A2, 100 << 16),
        (0xE7, 0),
        (0xE8, 0),
    ] {
        fake.set(msr, value);
    }
    if hwp {
        fake.set(0x770, 0);
        // highest 50, guaranteed 36, efficient 12, lowest 8
        fake.set(0x771, 50 | 36 << 8 | 12 << 16 | 8 << 24);
        fake.set(0x774, 0x8000_FF01);
    }
    fake
}

fn intel_frequency() -> bool {
    let mut fake = intel(true);
    let f = detect(&mut fake);
    let s = Scaling::probe(&mut fake, &f, 3_600_000, false);
    let mut set = |s: &Scaling, profile, boost| {
        s.apply(&mut fake, &f, profile, boost, 0);
        fake.written(0x774).unwrap_or(0)
    };
    let balanced = set(&s, Profile::Balanced, true);
    let fast = set(&s, Profile::Performance, true);
    let saving = set(&s, Profile::Powersave, false);
    let hwp = f.hwp
        && s.driver == Driver::Hwp
        && (s.lowest_khz, s.nominal_khz, s.highest_khz) == (800_000, 3_600_000, 5_000_000)
        && fake.written(0x770) == Some(1)
        && balanced == 8 | 50 << 8 | 0x80 << 24
        && fast == 50 | 50 << 8
        && saving == 8 | 36 << 8 | 0xFF << 24
        && fake.faults == 0;
    let mut fake = intel(false);
    let f = detect(&mut fake);
    let s = Scaling::probe(&mut fake, &f, 3_600_000, false);
    let mut set = |profile, boost, target| {
        s.apply(&mut fake, &f, profile, boost, target);
        (fake.written(0x199).unwrap_or(0) >> 8, fake.written(0x1B0).unwrap_or(99))
    };
    let fast = set(Profile::Performance, true, 0);
    let no_turbo = set(Profile::Performance, false, 0);
    let saving = set(Profile::Powersave, true, 0);
    let loaded = set(Profile::Balanced, true, s.on_demand(true, 9, 10));
    let half = set(Profile::Balanced, true, s.on_demand(true, 4, 10));
    hwp && s.driver == Driver::SpeedStep
        && (fast, no_turbo, saving) == ((50, 0), (36, 0), (8, 15))
        && (loaded.0, half.0) == (50, 29)
        && s.current_khz(&mut fake, &f) == 3_600_000
        && fake.faults == 0
}

/// A Zen 4 (family 0x19, model 0x61) with CPPC (`cppc`) or P-states only.
fn amd(cppc: bool) -> Fake {
    let leaves = [
        (5, [64, 64, 3, 0x11]),
        (6, [1 << 2, 0, 1, 0]),
        (0x8000_0007, [0, 0, 0, 1 << 7 | 1 << 8 | 1 << 9 | 1 << 14]),
        (0x8000_0008, [0, u32::from(cppc) << 27, 0, 0]),
    ];
    let mut fake = Fake::new(AMD, 0x19, 0x61, &leaves);
    // P0 4.5 GHz (FID 180, DID 8), P2 1.5 GHz; limit: fastest P0, slowest P2
    let define = |fid: u64, did: u64| 1 << 63 | did << 8 | fid;
    for (msr, value) in [
        (0xC001_0015, 0),
        // a limit holds P1 at the moment
        (0xC001_0061, 2 << 4 | 1),
        (0xC001_0062, 0),
        (0xC001_0063, 2),
        (0xC001_0064, define(180, 8)),
        (0xC001_0065, define(144, 8)),
        (0xC001_0066, define(90, 12)),
        (0xC001_0299, 16 << 8),
        (0xC001_029A, 0),
        (0xC001_029B, 0),
        (0xE7, 0),
        (0xE8, 0),
    ] {
        fake.set(msr, value);
    }
    if cppc {
        // lowest 30, nonlinear 60, nominal 90, highest 120
        for (msr, value) in [(0xC001_02B0, 30 | 60 << 8 | 90 << 16 | 120 << 24), (0xC001_02B1, 0), (0xC001_02B3, 0)] {
            fake.set(msr, value);
        }
    }
    fake
}

fn amd_frequency() -> bool {
    let mut fake = amd(true);
    let f = detect(&mut fake);
    let s = Scaling::probe(&mut fake, &f, 4_500_000, false);
    s.apply(&mut fake, &f, Profile::Balanced, true, 0);
    let balanced = fake.written(0xC001_02B3);
    s.apply(&mut fake, &f, Profile::Performance, false, 0);
    let fast = (fake.written(0xC001_02B3), fake.written(0xC001_0015));
    s.apply(&mut fake, &f, Profile::Powersave, true, 0);
    let cppc = f.cppc
        && s.driver == Driver::AmdCppc
        && (s.lowest_khz, s.highest_khz) == (1_500_000, 6_000_000)
        && fake.written(0xC001_02B1) == Some(1)
        && balanced == Some(120 | 60 << 8 | 0x80 << 24)
        && fast == (Some(90 | 90 << 8), Some(1 << 25))
        && fake.written(0xC001_02B3) == Some(120 | 30 << 8 | 0xFF << 24)
        && fake.written(0xC001_0015) == Some(0)
        && fake.faults == 0;
    let mut fake = amd(false);
    let f = detect(&mut fake);
    let s = Scaling::probe(&mut fake, &f, 4_500_000, false);
    let mut set = |profile, target| {
        s.apply(&mut fake, &f, profile, true, target);
        fake.written(0xC001_0062)
    };
    let steps = [set(Profile::Performance, 0), set(Profile::Powersave, 0), set(Profile::Balanced, 1)];
    cppc && s.driver == Driver::AmdPstate
        && (s.lowest_khz, s.highest_khz) == (1_500_000, 4_500_000)
        && steps == [Some(0), Some(2), Some(1)]
        && s.current_khz(&mut fake, &f) == 1_500_000
        && pstate_khz(0x1A, 1 << 63 | 800) == 4_000_000
        && pstate_khz(0x19, 180) == 0
        // families 10h/15h/16h: FID 4, DID 1; family 11h counts from 8; 12h is not decoded
        && [0x10, 0x15, 0x16].iter().all(|&family| pstate_khz(family, 1 << 63 | 1 << 6 | 4) == 1_000_000)
        && pstate_khz(0x11, 1 << 63 | 1 << 6 | 4) == 600_000
        && pstate_khz(0x12, 1 << 63 | 4) == 0
        && fake.faults == 0
}

fn intel_sensors() -> bool {
    let mut fake = intel(true);
    // 40 below the 100 degrees of the target, valid, logged throttling and a power limit at work
    fake.set(0x19C, 1 << 31 | 40 << 16 | 1 << 1 | 1 << 10);
    fake.set(0x1B1, 35 << 16 | 1);
    for (msr, value) in [(0x606, 14 << 8), (0x611, u64::from(u32::MAX) - 16383), (0x639, 0), (0x641, 0), (0x619, 0)] {
        fake.set(msr, value);
    }
    let mut p = Processor::new(&mut fake, false);
    p.sample(&mut fake, true, true, SECOND, SECOND);
    let first = fake.written(0x19C);
    // one second later the 32 bit counter has wrapped: 3 J
    fake.set(0x611, 2 * 16384);
    fake.set(0x19C, 40 << 16);
    fake.set(0xE7, 1_000_000);
    fake.set(0xE8, 1_500_000);
    p.sample(&mut fake, true, true, 2 * SECOND, SECOND);
    let energy = p.rapl.domains[0];
    first == Some(0xAAAA & !(1 << 1))
        && p.core.temperature.is_none()
        && p.core.throttle_events == 1
        && p.package.temperature == Some(65_000)
        && p.package.limit == Some(100_000)
        && p.package.throttling
        && (energy.microjoules, energy.milliwatts) == (3_000_000, 3000)
        && !p.rapl.domains[1].present
        && p.khz == 1_500_000
        && fake.faults == 0
        && cleared_without_hwp() == Some(0x2AA & !(1 << 1))
}

/// Without HWP and PLN only the bits every digital sensor has are written.
fn cleared_without_hwp() -> Option<u64> {
    let mut fake = intel(false);
    fake.set(0x19C, 1 << 1);
    let mut f = detect(&mut fake);
    f.power_limit_notice = false;
    super::sensors::Thermal::default().intel_core(&mut fake, &f);
    fake.written(0x19C)
}

fn firmware_boost() -> bool {
    let mut fake = amd(true);
    fake.set(0xC001_0015, 1 << 25);
    let f = detect(&mut fake);
    let off = firmware_boost_off(&mut fake, &f);
    let s = Scaling::probe(&mut fake, &f, 4_500_000, off);
    s.apply(&mut fake, &f, Profile::Balanced, true, 0);
    let amd = off
        && !s.turbo
        && s.highest_khz == 4_500_000
        && fake.written(0xC001_0015).is_none()
        && fake.written(0xC001_02B3) == Some(90 | 60 << 8 | 0x80 << 24);
    let mut fake = intel(true);
    fake.set(0x1A0, 1 << 38);
    let f = detect(&mut fake);
    let off = firmware_boost_off(&mut fake, &f);
    let s = Scaling::probe(&mut fake, &f, 3_600_000, off);
    s.apply(&mut fake, &f, Profile::Performance, true, 0);
    amd && off && s.highest_khz == 3_600_000 && fake.written(0x774) == Some(36 | 36 << 8) && fake.faults == 0
}

fn governors() -> bool {
    let kept = [Driver::Hwp, Driver::AmdCppc, Driver::SpeedStep, Driver::AmdPstate]
        .iter()
        .all(|&driver| Profile::ALL.iter().all(|&(p, _)| written_governor(driver, p, governor(driver, p)) == Some(p)));
    kept && written_governor(Driver::Hwp, Profile::Performance, "powersave") == Some(Profile::Balanced)
        && written_governor(Driver::SpeedStep, Profile::Performance, "powersave") == Some(Profile::Powersave)
        && written_governor(Driver::Hwp, Profile::Balanced, "ondemand").is_none()
}

fn amd_sensors() -> bool {
    let mut fake = amd(true);
    // Tctl 62.5; die 0 at 55.0, die 1 not there
    fake.smn = alloc::vec![(0x5_9800, 500 << 21), (0x5_9B08, 1 << 11 | 832)];
    let mut p = Processor::new(&mut fake, false);
    p.sample(&mut fake, true, true, SECOND, SECOND);
    fake.set(0xC001_029B, 10 << 16);
    fake.set(0xC001_029A, 2 << 16);
    p.sample(&mut fake, true, true, 3 * SECOND, SECOND);
    let mut old = Fake::new(AMD, 0x15, 2, &[]);
    old.pci = alloc::vec![(0xA4, 400 << 21)];
    let f = Features { vendor: Vendor::Amd, family: 0x15, ..Features::default() };
    let mut energy = Energy::default();
    energy.add(5, 0, 0);
    energy.add(4, 0, 1);
    p.amd.control == Some(62_500)
        && p.package.temperature == Some(62_500)
        && p.amd.dies[..2] == [Some(55_000), None]
        && p.rapl.domains[0].microjoules == 10_000_000
        && p.rapl.domains[0].milliwatts == 5000
        && p.rapl.domains[1].milliwatts == 1000
        && tctl(500 << 21 | 1 << 19) == 13_500
        && tctl_offset("AMD Ryzen 7 2700X Eight-Core Processor") == 10_000
        && super::sensors::AmdTemperature::read(&mut old, &f, 0).control == Some(50_000)
        && energy.microjoules == u64::from(u32::MAX) * 1_000_000
        && fake.faults == 0
}

fn idle_states() -> bool {
    let mut fake = intel(true);
    let f = detect(&mut fake);
    // leaf 5 lists C1, C1E, C3, C6, two C7 sub states and C8
    let table = Table::build(&f, &[]);
    let names: alloc::vec::Vec<&str> = table.states().iter().map(|s| s.name).collect();
    let firmware = [
        Some(cst::Cst { kind: 1, entry: Entry::Mwait(0), latency_us: 1 }),
        Some(cst::Cst { kind: 2, entry: Entry::Port(0x414), latency_us: 400 }),
        Some(cst::Cst { kind: 3, entry: Entry::Port(0x415), latency_us: 1000 }),
    ];
    let mut fake = amd(true);
    let amd = detect(&mut fake);
    let ports = Table::build(&Features { monitor: true, ..amd }, &firmware);
    let shallow = Table::build(&Features { monitor: true, deep_sleep_safe: false, ..amd }, &firmware);
    let bare = Table::build(&amd, &[]);
    // a `_CST` without C1: HLT comes first, and is all that is left where deep sleep is not safe
    let deeper = Table::build(&Features { monitor: true, ..amd }, &firmware[1..]);
    let unsafe_deep = Table::build(&Features { deep_sleep_safe: false, ..amd }, &firmware[1..]);
    names == ["C1", "C1E", "C3", "C6", "C7s", "C8"]
        && deeper.states().len() == 2
        && deeper.states()[0].entry == Entry::Halt
        && deeper.states()[1].entry == Entry::Port(0x414)
        && unsafe_deep.states().len() == 1
        && unsafe_deep.states()[0].entry == Entry::Halt
        && table.choose(0, false) == 0
        && table.choose(300, false) == 3
        && table.choose(10_000, false) == 5
        && table.choose(10_000, true) == 1
        && ports.states().len() == 2
        && ports.states()[1].entry == Entry::Port(0x414)
        && shallow.states().len() == 1
        && bare.states().len() == 1
        && bare.states()[0].entry == Entry::Halt
}

/// `Name (_CST, Package () { 2, {MWAIT C1}, {port 0x414, C2} })`
fn cst_aml() -> alloc::vec::Vec<u8> {
    let state = |space: u8, offset: u8, address: u64, kind: u8, latency: u16| {
        let mut buffer = alloc::vec![0x0A, 0x14, 0x82, 0x0C, 0x00, space, 8, offset, 0];
        buffer.extend_from_slice(&address.to_le_bytes());
        buffer.extend_from_slice(&[0x79, 0]);
        let mut fields = alloc::vec![4, 0x11, buffer.len() as u8 + 1];
        fields.extend(buffer);
        fields.extend_from_slice(&[0x0A, kind, 0x0B]);
        fields.extend_from_slice(&latency.to_le_bytes());
        fields.push(0x00);
        let mut state = alloc::vec![0x12, fields.len() as u8 + 1];
        state.extend(fields);
        state
    };
    let mut body = alloc::vec![3, 0x0A, 2];
    body.extend(state(0x7F, 2, 0, 1, 1));
    body.extend(state(1, 0, 0x414, 2, 400));
    // a two byte package length
    let length = body.len() + 2;
    let mut aml = alloc::vec![0x08, b'_', b'C', b'S', b'T', 0x12, 0x40 | (length & 0xF) as u8, (length >> 4) as u8];
    aml.extend(body);
    aml
}

fn cst_packages() -> bool {
    let aml = cst_aml();
    let good = cst::find(&aml).is_some_and(|(states, n)| {
        n == 2
            && states[0].is_some_and(|s| s.entry == Entry::Mwait(0) && s.kind == 1)
            && states[1].is_some_and(|s| s.entry == Entry::Port(0x414) && s.latency_us == 400)
    });
    let truncated = (0..aml.len()).all(|end| cst::find(&aml[..end]).is_none());
    // every byte broken in turn: nothing panics
    for at in 0..aml.len() {
        for value in [0, 0x11, 0x12, 0x7F, 0xFF] {
            let mut broken = aml.clone();
            broken[at] = value;
            let _ = cst::find(&broken);
        }
    }
    // functional fixed hardware of class 1 is HLT, not MWAIT
    let mut halting = aml.clone();
    let class = halting.windows(4).position(|w| w == [0x7F, 8, 2, 0]).map(|at| at + 2);
    if let Some(at) = class {
        halting[at] = 1;
    }
    let halt = class.is_some() && cst::find(&halting).is_some_and(|c| c.0[0].is_some_and(|s| s.entry == Entry::Halt));
    good && halt && truncated && cst::find(b"_CST").is_none()
}
