//! `power`: what the processors are set to and what they report; `power performance|balanced|powersave` and
//! `power boost on|off` change it (kept by `settings save`).

use crate::power::{self, Driver, Profile, Vendor, sensors};
use crate::{println, script, settings, task};
use alloc::format;
use alloc::string::String;

const USAGE: &str = "usage: power [performance | balanced | powersave | boost on|off]";

fn degrees(value: i32) -> String {
    format!("{}.{} C", value / 1000, value.unsigned_abs() % 1000 / 100)
}

fn watts(milliwatts: u32) -> String {
    format!("{}.{} W", milliwatts / 1000, milliwatts % 1000 / 100)
}

fn mhz(khz: u32) -> u32 {
    khz / 1000
}

fn frequency() {
    let Some(first) = power::processor(0) else { return };
    let s = first.scaling;
    if s.driver == Driver::None {
        let why = if first.features.hypervisor {
            "running under a hypervisor, which decides"
        } else if first.features.vendor == Vendor::Other {
            "unknown processor"
        } else {
            "this processor offers none"
        };
        println!("frequency control: none ({why})");
    } else if s.highest_khz == 0 {
        println!("frequency control: {} (this family's frequencies are not decoded)", s.driver.name());
    } else {
        println!(
            "frequency control: {}, {} to {} MHz, without turbo {} MHz",
            s.driver.name(),
            mhz(s.lowest_khz),
            mhz(s.highest_khz),
            mhz(s.nominal_khz)
        );
    }
}

fn processors() {
    let table = power::idle::table();
    for n in 0..task::cpu_count() {
        let Some(p) = power::processor(n) else { continue };
        let mut line = format!("CPU {n}:");
        if p.khz != 0 {
            line += &format!(" {} MHz", mhz(p.khz));
        }
        if let Some(t) = p.core.temperature {
            line += &format!(", {}", degrees(t));
        }
        if p.core.throttling {
            line += ", THROTTLING (too hot)";
        }
        if p.core.power_limited {
            line += ", held by a power limit";
        }
        if p.core.throttle_events != 0 {
            line += &format!(", throttled {} times", p.core.throttle_events);
        }
        line += ", idle";
        for (i, state) in table.map_or(&[][..], |t| t.states()).iter().enumerate() {
            let (entries, microseconds) = power::idle::statistics(n, i);
            line += &format!(" {} {} s ({entries})", state.name, microseconds / 1_000_000);
        }
        println!("{line}");
    }
}

fn package() {
    let Some(p) = power::processor(0) else { return };
    let amd = p.features.vendor == Vendor::Amd;
    match p.package.temperature {
        Some(t) => {
            let name = if amd { "Tdie" } else { "package" };
            let limit = p.package.limit.map_or(String::new(), |l| format!(" (limit {})", degrees(l)));
            println!("temperature: {name} {}{limit}", degrees(t));
            for (i, die) in p.amd.dies.iter().enumerate() {
                if let Some(t) = die {
                    println!("  core die {}: {}", i + 1, degrees(*t));
                }
            }
        }
        None => println!("temperature: not reported here"),
    }
    if p.package.throttling || p.package.throttle_events != 0 {
        let now = if p.package.throttling { "now; " } else { "" };
        println!("thermal throttling: {now}{} times since boot", p.package.throttle_events);
    }
    let mut any = false;
    for (i, domain) in p.rapl.domains.iter().enumerate().filter(|(_, d)| d.present) {
        let mut draw = domain.milliwatts;
        // AMD counts each core by itself
        if amd && i == 1 {
            draw = (0..task::cpu_count()).filter_map(power::processor).map(|p| p.rapl.domains[1].milliwatts).sum();
        }
        println!("power: {} {}", sensors::DOMAINS[i].0, watts(draw));
        any = true;
    }
    if !any {
        println!("power draw: not reported here");
    }
}

fn show() {
    let (profile, boost) = power::wanted();
    let locked = power::processor(0).is_some_and(|p| p.scaling.driver != Driver::None && !p.scaling.turbo);
    let boost = match boost {
        _ if locked => "off (the firmware has it disabled)",
        true => "on",
        false => "off",
    };
    println!("profile: {}, turbo/boost: {boost}", profile.name());
    frequency();
    package();
    processors();
}

pub fn power(args: &str) {
    let words = crate::pipe::words(args);
    let words: alloc::vec::Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => show(),
        [name] if Profile::find(name).is_some() => {
            let profile = Profile::find(name).unwrap_or_default();
            settings::update(|s| s.power_profile = profile);
            println!("power profile: {name}");
        }
        ["boost", value @ ("on" | "off")] => {
            settings::update(|s| s.power_boost = *value == "on");
            println!("turbo/boost: {value}");
        }
        _ => {
            println!("{USAGE}");
            script::fail();
        }
    }
}
