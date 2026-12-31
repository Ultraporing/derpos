//! The settings file `derpos.conf`: INI style, `[Category]` headings and `Key = value` lines, `#` comments,
//! names not case sensitive (`settings list` shows them all). DerpOS writes it and the commands and the
//! Settings dialog change it, but editing it by hand stays allowed: comments and lines this version does not
//! know are kept when it is saved, a bad line is reported with its number and ignored, the rest applies. Files
//! of the older flat format (`timezone=Europe/Berlin`) are still read and become the new format when saved.
//! It is read defensively (the boot volume is outside input the kernel trusts): a size limit, a limit on
//! lines, the last of a repeated key wins, nothing here can panic.
//!
//! One file, not one per area: the boot volume is FAT without journal or atomic rename, and a single small
//! write is the one that cannot leave settings half saved.

use super::keys::{self, CATEGORY_NAMES, Key};
use super::volumes;
use super::{CATEGORIES, Settings, find_language, find_region};
use crate::files::mounttab;
use crate::{clock, keymap};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Larger files are refused as a whole (and the system starts with the defaults).
pub const MAX_BYTES: usize = 8192;
const MAX_LINES: usize = 200;
/// At most this many bad lines are described one by one.
const MAX_PROBLEMS: usize = 8;
/// Name of the file in the root of the boot volume.
pub const FILE_NAME: &str = "derpos.conf";
const HEADER: &str = "# DerpOS settings, written by DerpOS. You may edit this file; run `settings load` afterwards.\n# `settings list` shows every key with its allowed values.\n";

fn flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" | "on" => Some(true),
        "no" | "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

/// The settings as the text of a new file.
pub fn to_text(s: &Settings) -> String {
    let mut out = String::from(HEADER);
    for category in CATEGORY_NAMES {
        out += &format!("\n[{category}]\n");
        for (key, value) in keys::lines(s).iter().filter(|(k, _)| k.category == category) {
            out += &format!("{} = {value}\n", key.name);
        }
    }
    out + &volumes::section_text(&s.aliases)
}

/// The text of `old` with the values of the known keys replaced by the current ones: comments, blank lines and
/// lines of unknown keys stay where they are, keys that were missing are added to their `[Category]`, old flat
/// keys are dropped (they are written in the new place). Falls back to a new file if the result is too large.
pub fn merge_text(old: &str, s: &Settings) -> String {
    let current = keys::lines(s);
    let mut seen: Vec<&str> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    let mut section: Option<&str> = None;
    // the aliases are written as a whole at the end: the old lines go, so a removed alias does not come back
    let mut in_volumes = false;
    for line in old.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_volumes = name.trim().eq_ignore_ascii_case(volumes::SECTION);
            section = keys::category(name);
            if !in_volumes {
                out.push(String::from(line));
            }
            continue;
        }
        if in_volumes {
            continue;
        }
        let key =
            trimmed.split_once('=').filter(|_| !trimmed.starts_with('#')).and_then(|(k, _)| keys::find(k, section));
        match key {
            Some(key) if section == Some(key.category) && !seen.contains(&key.name) => {
                seen.push(key.name);
                let value = current.iter().find(|(k, _)| k.name == key.name).map(|(_, v)| v.as_str()).unwrap_or("");
                let name = trimmed.split_once('=').map_or(key.name, |(k, _)| k.trim());
                out.push(format!("{name} = {value}"));
            }
            Some(_) => {} // a repeat, or an old flat key: written where it belongs
            None => out.push(String::from(line)),
        }
    }
    for category in CATEGORY_NAMES {
        let missing: Vec<String> = current
            .iter()
            .filter(|(k, _)| k.category == category && !seen.contains(&k.name))
            .map(|(k, v)| format!("{} = {v}", k.name))
            .collect();
        if missing.is_empty() {
            continue;
        }
        let header = out.iter().position(|l| {
            l.trim().strip_prefix('[').and_then(|r| r.strip_suffix(']')).and_then(keys::category) == Some(category)
        });
        match header {
            Some(at) => {
                for (n, line) in missing.into_iter().enumerate() {
                    out.insert(at + 1 + n, line);
                }
            }
            None => {
                out.push(format!("\n[{category}]"));
                out.extend(missing);
            }
        }
    }
    let mut text = out.join("\n");
    text = String::from(text.trim_end()) + "\n" + &volumes::section_text(&s.aliases);
    if text.len() > MAX_BYTES - 256 || !old.contains('=') { to_text(s) } else { text }
}

/// How many lines of a file were used and how many were ignored, and why (the first few).
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub applied: usize,
    pub ignored: usize,
    /// `line 7: unknown key`, `line 9: invalid value for region`
    pub problems: Vec<String>,
    /// The keys (`Category.Key`) the file set.
    pub keys: Vec<&'static str>,
}

/// The value of a server list: names or addresses separated by commas.
fn servers(value: &str) -> Option<Vec<String>> {
    if value == "default" {
        return Some(clock::sntp::DEFAULT_SERVERS.iter().map(|s| String::from(*s)).collect());
    }
    let list: Vec<&str> = value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    let fine = !list.is_empty()
        && list.len() <= clock::sntp::MAX_SERVERS
        && list.iter().all(|s| clock::sntp::split_server(s).is_some());
    fine.then(|| list.iter().map(|s| String::from(*s)).collect())
}

/// `none`, or up to 8 volumes separated by commas: each a volume id `dXpY` or an alias, then optionally the path of a
/// mount point (`Games /mnt/games`), then optionally ` -w`,
/// nothing else (an alias cannot hold a comma). Each is handed to `mount`; the first becomes the current volume.
/// An alias is the stable choice: `dXpY` changes with the port a disk is on.
fn mount_target(value: &str) -> Option<String> {
    if value.eq_ignore_ascii_case("none") {
        return Some(String::new());
    }
    let entries: Vec<&str> = value.split(',').map(str::trim).collect();
    let fine = |entry: &&str| {
        let (name, point, _) = mounttab::split_entry(entry);
        let point_fine = point.is_none_or(|path| path.len() <= 255 && mounttab::point_path(path).is_ok());
        point_fine && (volumes::is_id(name) || volumes::check_name(name).is_ok())
    };
    (entries.len() <= 8 && entries.iter().all(|e| fine(e))).then(|| entries.join(", "))
}

/// `Storage.SecureDelete`: up to 8 absolute paths (not `/` itself, no `.` or `..`), or none.
fn secure_list(value: &str) -> Option<Vec<String>> {
    if value.eq_ignore_ascii_case("none") || value.trim().is_empty() {
        return Some(Vec::new());
    }
    let fine = |p: &str| {
        let parts = || p.split('/').skip(1);
        p.starts_with('/')
            && p.len() <= 255
            && !p.chars().any(char::is_control)
            && parts().all(|c| !c.is_empty() && c != "." && c != "..")
    };
    let list: Vec<String> =
        value.split(',').map(|p| String::from(p.trim().trim_end_matches('/'))).filter(|p| !p.is_empty()).collect();
    (list.len() <= 8 && list.iter().all(|p| fine(p))).then_some(list)
}

/// Sets the key; false if the value is not valid for it.
fn set_value(s: &mut Settings, key: &Key, value: &str) -> bool {
    let layouts = keymap::layouts();
    let lower = value.to_ascii_lowercase();
    match key.legacy {
        "language" => find_language(value).map(|v| s.language = v).is_some(),
        "region" => find_region(value).map(|v| s.region = v).is_some(),
        "keyboard.layout" => keymap::find(value).map(|v| s.layout = v).is_some(),
        "keyboard.layouts" => {
            let found: Option<Vec<usize>> = value.split(',').map(|c| keymap::find(c.trim())).collect();
            found
                .filter(|list| !list.is_empty() && list.len() <= layouts.len())
                .map(|list| {
                    s.layouts = list.iter().fold(0, |mask, &i| mask | 1 << i);
                    // a list in the order of the table is no choice of an order: layouts enabled later then
                    // take their place in the table
                    let sorted = list.windows(2).all(|w| w.first() <= w.last());
                    s.layout_order = if sorted { Default::default() } else { list };
                })
                .is_some()
        }
        "keyboard.shortcut" => keymap::Shortcut::parse(value).map(|v| s.shortcut = v).is_some(),
        "timezone" => clock::zones::ZONES.iter().position(|z| z.name == value).map(|v| s.zone = v).is_some(),
        "timezone.auto" => flag(value).map(|v| s.auto_zone = v).is_some(),
        "timezone.dst" => flag(value).map(|v| s.dst_auto = v).is_some(),
        "rtc" => match lower.as_str() {
            "utc" => Some(false),
            "local" => Some(true),
            _ => flag(value),
        }
        .map(|v| s.rtc_local = v)
        .is_some(),
        "time.hours" => match lower.as_str() {
            "24" => Some(Some(true)),
            "12" => Some(Some(false)),
            "auto" => Some(None),
            _ => flag(value).map(Some),
        }
        .map(|v| s.hour24 = v)
        .is_some(),
        "time.auto" => flag(value).map(|v| s.auto_time = v).is_some(),
        "time.servers" => servers(value).map(|v| s.time_servers = v).is_some(),
        "clock.weekday" => flag(value).map(|v| s.show_weekday = v).is_some(),
        "clock.date" => flag(value).map(|v| s.show_date = v).is_some(),
        "clock.seconds" => flag(value).map(|v| s.show_seconds = v).is_some(),
        "clock.week" => flag(value).map(|v| s.show_week = v).is_some(),
        "display.rotation" => {
            ["0", "90", "180", "270"].iter().position(|v| *v == lower).map(|v| s.display.turns = v as u8).is_some()
        }
        "display.zoom" => {
            let zoom = lower.parse().ok().filter(|z| crate::screen::ZOOMS.contains(z));
            zoom.map(|v| s.display.zoom = v).is_some()
        }
        "display.colors" => flag(value).map(|v| s.colors = v).is_some(),
        "display.theme" => {
            let theme =
                crate::highlight::THEMES.iter().position(|t| *t == lower || (lower == "high" && t.starts_with("high")));
            theme.map(|v| s.color_theme = v as u8).is_some()
        }
        "display.desktop" => crate::gui::theme::find(&lower).map(|v| s.desktop_theme = v).is_some(),
        "security.perf_event_paranoid" => {
            let level = lower.parse::<i8>().ok().filter(|l| (-1..=3).contains(l));
            level.map(|v| s.perf_paranoid = v).is_some()
        }
        "power.profile" => crate::power::Profile::find(&lower).map(|v| s.power_profile = v).is_some(),
        "power.boost" => flag(value).map(|v| s.power_boost = v).is_some(),
        "keyboard.repeat_delay" => {
            let ms = lower.trim_end_matches("ms").trim().parse::<u32>().ok().filter(|ms| (100..=2000).contains(ms));
            ms.map(|v| s.repeat_delay = crate::input::repeat::round_delay(v)).is_some()
        }
        "keyboard.repeat_rate" => {
            let rate = lower.parse::<u32>().ok().filter(|r| crate::input::repeat::RATES.contains(r));
            rate.map(|v| s.repeat_rate = v).is_some()
        }
        "autostart.enabled" => flag(value).map(|v| s.autostart = v).is_some(),
        "autostart.limit" => {
            let steps = lower.parse::<u64>().ok().filter(|n| (1..=1_000_000).contains(n));
            steps.map(|v| s.autostart_limit = v).is_some()
        }
        "storage.mount" => mount_target(value).map(|v| s.mount = v).is_some(),
        "storage.secure_delete" => secure_list(value).map(|v| s.secure_delete = v).is_some(),
        other => {
            let name = other.strip_prefix("format.").unwrap_or("");
            let Some((category, _)) = CATEGORIES.iter().find(|(_, n)| *n == name) else { return false };
            if lower == "default" {
                s.formats[*category as usize] = None;
                true
            } else {
                find_region(value).map(|v| s.formats[*category as usize] = Some(v)).is_some()
            }
        }
    }
}

/// Sets one key (`Category.Key`, a key name, an old flat name or an alias); the reason if the key is unknown or
/// the value is not valid (then the allowed values).
pub fn try_set(s: &mut Settings, key: &str, value: &str) -> Result<(), &'static str> {
    try_set_in(s, None, key, value).map(|_| ())
}

fn try_set_in(s: &mut Settings, section: Option<&str>, key: &str, value: &str) -> Result<&'static Key, &'static str> {
    let found = keys::find(key, section).ok_or("unknown key")?;
    if set_value(s, found, value) { Ok(found) } else { Err(found.help) }
}

/// Sets one key; false if the key is unknown or the value is not valid.
pub fn set_key(s: &mut Settings, key: &str, value: &str) -> bool {
    try_set(s, key, value).is_ok()
}

/// Reads the text of a file into `s`. A file that is too large is refused as a whole.
pub fn parse(text: &[u8], s: &mut Settings) -> Result<Report, &'static str> {
    if text.len() > MAX_BYTES {
        return Err("settings file too large");
    }
    let text = String::from_utf8_lossy(text);
    let mut report = Report { applied: 0, ignored: 0, problems: Vec::new(), keys: Vec::new() };
    let mut section: Option<&str> = None;
    let mut unknown_section = false;
    // a `[Volumes]` section replaces the aliases as a whole
    let (mut in_volumes, mut aliases) = (false, None::<Vec<(String, String)>>);
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let problem = |report: &mut Report, reason: &str, what: &str| {
            report.ignored += 1;
            if report.problems.len() < MAX_PROBLEMS {
                let shown: String = what.chars().filter(|c| !c.is_control()).take(40).collect();
                report.problems.push(format!("line {}: {reason} ({shown})", n + 1));
            }
        };
        if n >= MAX_LINES || line.len() > 200 {
            problem(&mut report, "line too long or too far down", "");
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_volumes = name.trim().eq_ignore_ascii_case(volumes::SECTION);
            if in_volumes {
                aliases.get_or_insert_with(Vec::new);
            }
            section = keys::category(name);
            unknown_section = section.is_none() && !in_volumes;
            if unknown_section {
                problem(&mut report, "unknown category, its lines are ignored", name);
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            problem(&mut report, "no key = value", line);
            continue;
        };
        if unknown_section {
            report.ignored += 1;
            continue;
        }
        if let (true, Some(list)) = (in_volumes, aliases.as_mut()) {
            match volumes::read_line(list, &key.trim().to_ascii_lowercase(), value.trim()) {
                Ok(()) => report.applied += 1,
                Err(reason) => problem(&mut report, reason, key.trim()),
            }
            continue;
        }
        // 0.14 wrote `time.auto=no` into every flat file because it was the default then, not a choice
        if section.is_none() && key.trim() == "time.auto" && flag(value.trim()) == Some(false) {
            continue;
        }
        match try_set_in(s, section, key.trim(), value.trim()) {
            Ok(found) => {
                report.applied += 1;
                if !report.keys.contains(&found.name) {
                    report.keys.push(found.name);
                }
            }
            Err(reason) => {
                problem(&mut report, if reason == "unknown key" { "unknown key" } else { "invalid value" }, key.trim())
            }
        }
    }
    if let Some(list) = aliases {
        s.aliases = list;
    }
    Ok(report)
}

/// Applies the text of a settings file to the running system.
pub fn load_text(text: &[u8]) -> Result<Report, &'static str> {
    let mut s = super::get();
    let report = parse(text, &mut s)?;
    super::set(s);
    if report.applied > 0 {
        super::mark_saved(&report.keys);
    }
    Ok(report)
}
