//! The part of `/sys` Linux programs read about processors and power, laid out as Linux does: `cpufreq`, `cpuidle`,
//! `thermal_throttle`, `intel_pstate`, `platform_profile`, the thermal zone, `hwmon` and RAPL's `powercap`. Only what the machine has
//! is there. Governor, preference and turbo/boost can be written (with the right to configure).

use super::sysfs::Node;
use crate::power::freq::{governor, written_governor};
use crate::power::{self, Driver, Processor, Profile, Vendor, sensors};
use crate::{settings, task};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const CPU: &str = "/sys/devices/system/cpu";
/// Samples are a second apart, so the energy counters tell a program no more than that.
const ENERGY_RANGE: u64 = u64::MAX;

fn text(value: impl core::fmt::Display) -> Option<Node> {
    Some(Node::File(format!("{value}\n").into_bytes()))
}

fn folder(names: Vec<(String, u8)>) -> Option<Node> {
    Some(Node::Folder(names.into_iter().map(|(n, kind)| (n, kind, 0)).collect()))
}

fn files(names: &[&str]) -> Vec<(String, u8)> {
    names.iter().map(|n| (n.to_string(), b'f')).collect()
}

fn folders(names: &[&str]) -> Vec<(String, u8)> {
    names.iter().map(|n| (n.to_string(), b'd')).collect()
}

/// `prefix<number>` with a number below `count`, in its one spelling.
fn numbered(name: &str, prefix: &str, count: usize) -> Option<usize> {
    let digits = name.strip_prefix(prefix)?;
    digits.parse::<usize>().ok().filter(|&n| n < count && n.to_string() == digits)
}

/// The driver chooses the frequency itself and takes an energy/performance preference.
fn preferences(driver: Driver) -> bool {
    matches!(driver, Driver::Hwp | Driver::AmdCppc)
}

const CPUFREQ: [&str; 10] = [
    "affected_cpus",
    "related_cpus",
    "cpuinfo_min_freq",
    "cpuinfo_max_freq",
    "scaling_min_freq",
    "scaling_max_freq",
    "scaling_cur_freq",
    "scaling_driver",
    "scaling_governor",
    "scaling_available_governors",
];

fn cpufreq(n: usize, p: &Processor, name: &str) -> Option<Node> {
    let s = p.scaling;
    let (profile, boost) = power::wanted();
    let ceiling = if boost { s.highest_khz } else { s.nominal_khz };
    // a frequency that is not known has no file
    let known = |file: &str| match file {
        "scaling_cur_freq" => p.khz != 0,
        _ => s.highest_khz != 0 || !(file.ends_with("_freq") || file == "base_frequency"),
    };
    if !name.is_empty() && !known(name) {
        return None;
    }
    match name {
        "" => {
            let mut names = files(&CPUFREQ);
            names.extend(files(&["base_frequency"]));
            if preferences(s.driver) {
                names.extend(files(&["energy_performance_preference", "energy_performance_available_preferences"]));
            }
            names.retain(|f| known(&f.0));
            folder(names)
        }
        "affected_cpus" | "related_cpus" => text(n),
        "cpuinfo_min_freq" => text(s.lowest_khz),
        "cpuinfo_max_freq" => text(s.highest_khz),
        "base_frequency" => text(s.nominal_khz),
        "scaling_min_freq" => text(if profile == Profile::Performance { ceiling } else { s.lowest_khz }),
        "scaling_max_freq" => {
            text(if profile == Profile::Powersave && s.driver.needs_load() { s.lowest_khz } else { ceiling })
        }
        "scaling_cur_freq" => text(p.khz),
        "scaling_driver" => text(s.driver.name()),
        "scaling_governor" => text(governor(s.driver, profile)),
        "scaling_available_governors" if preferences(s.driver) => text("performance powersave"),
        "scaling_available_governors" => text("ondemand performance powersave"),
        "energy_performance_preference" if preferences(s.driver) => text(match profile {
            Profile::Performance => "performance",
            Profile::Balanced => "balance_performance",
            Profile::Powersave => "power",
        }),
        "energy_performance_available_preferences" if preferences(s.driver) => {
            text("default performance balance_performance balance_power power")
        }
        _ => None,
    }
}

fn cpuidle(n: usize, rest: &str) -> Option<Node> {
    let states = power::idle::table()?.states();
    if rest.is_empty() {
        return folder((0..states.len()).map(|i| (format!("state{i}"), b'd')).collect());
    }
    let (state, name) = rest.split_once('/').unwrap_or((rest, ""));
    let i = numbered(state, "state", states.len())?;
    let s = states[i];
    let (entries, microseconds) = power::idle::statistics(n, i);
    match name {
        "" => folder(files(&["name", "desc", "latency", "residency", "usage", "time"])),
        "name" => text(s.name),
        "desc" => match s.entry {
            power::cst::Entry::Mwait(hint) => text(format_args!("MWAIT 0x{hint:02x}")),
            power::cst::Entry::Port(port) => text(format_args!("ACPI IOPORT 0x{port:x}")),
            power::cst::Entry::Halt => text("ACPI HLT"),
        },
        "latency" => text(s.latency_us),
        "residency" => text(s.residency_us),
        "usage" => text(entries),
        "time" => text(microseconds),
        _ => None,
    }
}

fn one_cpu(n: usize, rest: &str) -> Option<Node> {
    let p = power::processor(n)?;
    let (name, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let scaling = p.scaling.driver != Driver::None;
    let throttle = p.core.limit.is_some();
    match name {
        "" => {
            let mut names = folders(&["cpuidle"]);
            if scaling {
                names.extend(folders(&["cpufreq"]));
            }
            if throttle {
                names.extend(folders(&["thermal_throttle"]));
            }
            folder(names)
        }
        "cpufreq" if scaling => cpufreq(n, &p, rest),
        "cpuidle" => cpuidle(n, rest),
        "thermal_throttle" if throttle => match rest {
            "" => folder(files(&["core_throttle_count", "core_power_limit_count", "package_throttle_count"])),
            "core_throttle_count" => text(p.core.throttle_events),
            "core_power_limit_count" => text(p.core.power_limit_events),
            "package_throttle_count" => text(power::processor(0)?.package.throttle_events),
            _ => None,
        },
        _ => None,
    }
}

/// `/sys/devices/system/cpu` and below.
fn cpus(rest: &str) -> Option<Node> {
    let count = task::cpu_count().max(1);
    let first = power::processor(0).unwrap_or_default();
    let intel = matches!(first.scaling.driver, Driver::Hwp | Driver::SpeedStep);
    let boost = first.features.boost_control;
    let (name, below) = rest.split_once('/').unwrap_or((rest, ""));
    if let Some(n) = numbered(name, "cpu", count) {
        return one_cpu(n, below);
    }
    match (name, below) {
        ("", "") => {
            let mut names: Vec<(String, u8)> = (0..count).map(|n| (format!("cpu{n}"), b'd')).collect();
            names.extend(files(&["online", "possible", "present"]));
            if intel {
                names.extend(folders(&["intel_pstate"]));
            }
            if boost {
                names.extend(folders(&["cpufreq"]));
            }
            folder(names)
        }
        ("online" | "possible" | "present", "") if count == 1 => text(0),
        ("online" | "possible" | "present", "") => text(format_args!("0-{}", count - 1)),
        ("intel_pstate", "") if intel => folder(files(&["no_turbo", "status"])),
        ("intel_pstate", "no_turbo") if intel => text(u8::from(!(power::wanted().1 && first.scaling.turbo))),
        ("intel_pstate", "status") if intel => text("active"),
        ("cpufreq", "") if boost => folder(files(&["boost"])),
        ("cpufreq", "boost") if boost => text(u8::from(power::wanted().1 && first.scaling.turbo)),
        _ => None,
    }
}

/// hwmon's sensors: (label, temperature, limit), numbered from 1; a missing number keeps its place.
fn sensors_of(p: &Processor) -> Vec<(usize, String, i32, Option<i32>)> {
    let mut found = Vec::new();
    if p.features.vendor == Vendor::Amd {
        if let Some(t) = p.amd.control {
            found.push((1, String::from("Tctl"), t, None));
            if p.amd.offset != 0 {
                found.push((2, String::from("Tdie"), t - p.amd.offset, None));
            }
        }
        for (i, die) in p.amd.dies.iter().enumerate() {
            if let Some(t) = die {
                found.push((3 + i, format!("Tccd{}", i + 1), *t, None));
            }
        }
        return found;
    }
    if let Some(t) = p.package.temperature {
        found.push((1, String::from("Package id 0"), t, p.package.limit));
    }
    for n in 0..task::cpu_count() {
        if let Some(c) = power::processor(n)
            && let Some(t) = c.core.temperature
        {
            found.push((2 + n, format!("Core {n}"), t, c.core.limit));
        }
    }
    found
}

fn hwmon(p: &Processor, rest: &str) -> Option<Node> {
    let found = sensors_of(p);
    if rest.is_empty() {
        let mut names = files(&["name"]);
        for (i, _, _, limit) in &found {
            names.extend([(format!("temp{i}_input"), b'f'), (format!("temp{i}_label"), b'f')]);
            if limit.is_some() {
                names.push((format!("temp{i}_crit"), b'f'));
            }
        }
        return folder(names);
    }
    if rest == "name" {
        return text(if p.features.vendor == Vendor::Amd { "k10temp" } else { "coretemp" });
    }
    let (number, what) = rest.strip_prefix("temp")?.split_once('_')?;
    let (_, label, value, limit) = found.iter().find(|s| s.0.to_string() == number)?;
    match what {
        "input" => text(value),
        "label" => text(label),
        "crit" => text((*limit)?),
        _ => None,
    }
}

/// `/sys/class/powercap`: the package as `intel-rapl:0`, the other domains as its parts (Linux names them so on AMD
/// too).
fn powercap(p: &Processor, rest: &str) -> Option<Node> {
    let amd = p.features.vendor == Vendor::Amd;
    let zones: Vec<(String, usize)> = (0..p.rapl.domains.len())
        .filter(|&i| p.rapl.domains[i].present)
        .map(|i| (if i == 0 { String::from("intel-rapl:0") } else { format!("intel-rapl:0:{}", i - 1) }, i))
        .collect();
    if rest.is_empty() {
        return folder(zones.iter().map(|z| (z.0.clone(), b'd')).collect());
    }
    let (zone, name) = rest.split_once('/').unwrap_or((rest, ""));
    let i = zones.iter().find(|z| z.0 == zone)?.1;
    let energy = if amd && i == 1 {
        (0..task::cpu_count()).filter_map(power::processor).map(|p| p.rapl.domains[1].microjoules).sum()
    } else {
        p.rapl.domains[i].microjoules
    };
    match name {
        "" => folder(files(&["name", "energy_uj", "max_energy_range_uj"])),
        "name" => text(sensors::DOMAINS[i].0),
        "energy_uj" => text(energy),
        "max_energy_range_uj" => text(ENERGY_RANGE),
        _ => None,
    }
}

/// `/sys/class` and below.
fn class(rest: &str) -> Option<Node> {
    let p = power::processor(0).unwrap_or_default();
    // as on Linux, only Intel's package sensor is a thermal zone
    let zone = p.features.vendor == Vendor::Intel && p.package.temperature.is_some();
    let monitor = !sensors_of(&p).is_empty();
    let energy = p.rapl.domains.iter().any(|d| d.present);
    let (name, below) = rest.split_once('/').unwrap_or((rest, ""));
    match name {
        "" => {
            let classes = [("thermal", zone), ("hwmon", monitor), ("powercap", energy)];
            folder(classes.iter().filter(|c| c.1).map(|c| (c.0.to_string(), b'd')).collect())
        }
        "thermal" if zone => match below {
            "" => folder(folders(&["thermal_zone0"])),
            "thermal_zone0" => folder(files(&["type", "temp"])),
            "thermal_zone0/type" => text("x86_pkg_temp"),
            "thermal_zone0/temp" => text(p.package.temperature?),
            _ => None,
        },
        "hwmon" if monitor => match below.split_once('/').unwrap_or((below, "")) {
            ("", "") => folder(folders(&["hwmon0"])),
            ("hwmon0", rest) => hwmon(&p, rest),
            _ => None,
        },
        "powercap" if energy => powercap(&p, below),
        _ => None,
    }
}

/// The node at `path` (no links, "." or ".." in it), if it is part of the power tree.
pub(super) fn node(path: &str) -> Option<Node> {
    let below =
        |root: &str| path.strip_prefix(root).and_then(|r| if r.is_empty() { Some(r) } else { r.strip_prefix('/') });
    match path {
        "/sys" => folder(folders(&["class", "devices", "firmware"])),
        // the profile itself, as Linux offers it where the machine has profiles (power-profiles-daemon reads it)
        "/sys/firmware" => folder(folders(&["acpi"])),
        "/sys/firmware/acpi" => folder(files(&["platform_profile", "platform_profile_choices"])),
        "/sys/firmware/acpi/platform_profile_choices" => text("low-power balanced performance"),
        "/sys/firmware/acpi/platform_profile" => text(match power::wanted().0 {
            Profile::Performance => "performance",
            Profile::Balanced => "balanced",
            Profile::Powersave => "low-power",
        }),
        "/sys/devices" => folder(folders(&["system"])),
        "/sys/devices/system" => folder(folders(&["cpu"])),
        _ => below(CPU).and_then(cpus).or_else(|| below("/sys/class").and_then(class)),
    }
}

fn parse(path: &str, value: &str) -> Option<(Option<Profile>, Option<bool>)> {
    let name = path.rsplit('/').next()?;
    let scaling = power::processor(0).map(|p| p.scaling).unwrap_or_default();
    // turbo/boost that the firmware switched off cannot be switched on
    let switch = |on: bool| (scaling.turbo || !on).then_some((None, Some(on)));
    let profile = match (name, value) {
        ("scaling_governor", _) => written_governor(scaling.driver, power::wanted().0, value)?,
        ("energy_performance_preference" | "platform_profile", "performance") => Profile::Performance,
        ("energy_performance_preference", "default" | "balance_performance") => Profile::Balanced,
        ("energy_performance_preference", "balance_power" | "power") => Profile::Powersave,
        ("platform_profile", "balanced") => Profile::Balanced,
        ("platform_profile", "low-power") => Profile::Powersave,
        ("boost", "0" | "1") => return switch(value == "1"),
        ("no_turbo", "0" | "1") => return switch(value == "0"),
        _ => return None,
    };
    Some((Some(profile), None))
}

/// Is this one of the files a program may write?
pub(super) fn writable(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    ["scaling_governor", "energy_performance_preference", "boost", "no_turbo", "platform_profile"].contains(&name)
        && matches!(node(path), Some(Node::File(_)))
}

/// What was written to such a file; false if it is no value of it.
pub(super) fn set(path: &str, data: &[u8]) -> bool {
    let value = core::str::from_utf8(data).map(str::trim).unwrap_or("");
    // writing back what is read changes nothing
    if matches!(node(path), Some(Node::File(now)) if now.trim_ascii() == value.as_bytes()) {
        return true;
    }
    let Some((profile, boost)) = parse(path, value) else { return false };
    settings::update(|s| {
        s.power_profile = profile.unwrap_or(s.power_profile);
        s.power_boost = boost.unwrap_or(s.power_boost);
    });
    true
}
