//! `tz` and `timedatectl`: the time zone, the hardware clock mode and the time as the system sees it.

use crate::clock::{self, format, local, zones};
use crate::{println, script, settings};
use alloc::string::String;
use alloc::vec::Vec;

fn describe_zone(index: usize, utc: i64) -> String {
    let zone = zones::get(index);
    let offset = local::offset_at(zone, utc);
    alloc::format!(
        "{} ({}, {}{})",
        zone.name,
        offset.abbreviation,
        format::offset_text(offset.seconds, false),
        if offset.dst {
            ", daylight saving time"
        } else if zone.rule != zones::Rule::None {
            ", standard time"
        } else {
            ""
        }
    )
}

fn show() {
    let utc = clock::now().unwrap_or(0);
    println!("time zone: {}", describe_zone(local::zone_index(), utc));
    println!("hardware clock keeps: {}", if local::rtc_is_local() { "local time" } else { "UTC" });
}

fn list(filter: &str) {
    let filter = filter.to_ascii_lowercase();
    let utc = clock::now().unwrap_or(0);
    let mut shown = 0;
    for (i, zone) in zones::ZONES.iter().enumerate() {
        if filter.is_empty() || zone.name.to_ascii_lowercase().contains(&filter) {
            let offset = local::offset_at(zone, utc);
            let mark = if i == local::zone_index() { '*' } else { ' ' };
            println!(
                "{mark} {:<34} {:<6} {}",
                zone.name,
                offset.abbreviation,
                format::offset_text(offset.seconds, true)
            );
            shown += 1;
        }
    }
    if shown == 0 {
        println!("no zone matches \"{filter}\" (the table is compact, not the full tz database)");
    }
}

fn set_zone(name: &str) {
    let Some(index) = zones::find(name) else {
        println!("tz: unknown zone \"{name}\" (try: tz list {})", name.rsplit('/').next().unwrap_or(""));
        script::fail();
        return;
    };
    settings::update(|s| s.zone = index);
    println!("time zone: {}", describe_zone(index, clock::now().unwrap_or(0)));
}

fn set_rtc(mode: &str) {
    match mode {
        "utc" | "local" => {
            settings::update(|s| s.rtc_local = mode == "local");
            println!("hardware clock keeps: {}", if mode == "local" { "local time" } else { "UTC" });
        }
        _ => {
            println!("usage: tz rtc utc|local");
            script::fail();
        }
    }
}

/// `tz`, `tz list [filter]`, `tz set <zone>`, `tz rtc utc|local`.
pub fn tz(args: &str) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => show(),
        ["list"] => list(""),
        ["list", filter] => list(filter),
        ["set", name] => set_zone(name),
        ["rtc", mode] => set_rtc(mode),
        _ => {
            println!("usage: tz | tz list [filter] | tz set <zone, like Europe/Berlin> | tz rtc utc|local");
            script::fail();
        }
    }
}

/// `timedatectl [status | set-timezone <zone> | list-timezones [filter] | set-local-rtc yes|no | set-ntp yes|no |
/// set-time "YYYY-MM-DD HH:MM[:SS]"]`.
pub fn timedatectl(args: &str) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["status"] => status(),
        ["set-timezone", name] => set_zone(name),
        ["list-timezones"] => list(""),
        ["list-timezones", filter] => list(filter),
        ["set-local-rtc", v] => set_rtc(if matches!(*v, "yes" | "true" | "1") { "local" } else { "utc" }),
        ["set-ntp", v] => super::date::ntp(if matches!(*v, "yes" | "true" | "1") { "on" } else { "off" }),
        ["set-time", text] => super::date::date(&alloc::format!("-s \"{text}\"")),
        _ => {
            println!(
                "usage: timedatectl [status|set-timezone Z|list-timezones [F]|set-local-rtc yes|no|set-ntp yes|no|set-time T]"
            );
            script::fail();
        }
    }
}

fn status() {
    let Some(utc) = clock::now() else {
        println!("the clock does not work");
        script::fail();
        return;
    };
    let (c, offset) = local::local(utc);
    println!("      Local time: {}", format::format("%a %F %T %Z", &c, &offset, utc));
    let zero = local::Offset { seconds: 0, dst: false, abbreviation: "UTC" };
    let universal = format::format("%a %F %T UTC", &clock::civil::from_unix(utc), &zero, utc);
    println!("  Universal time: {universal}");
    println!("       Time zone: {}", describe_zone(local::zone_index(), utc));
    println!("   RTC in local TZ: {}", if local::rtc_is_local() { "yes" } else { "no" });
    println!("  Automatic time: {}", if settings::get().auto_time { "yes" } else { "no" });
}
