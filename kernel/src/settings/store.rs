//! The settings file `derpos.conf`: `key=value` lines, `#` comments. It is read defensively (the boot
//! volume is outside input the kernel trusts): a size limit, a limit on lines, unknown or invalid keys are
//! ignored, the last of a repeated key wins, nothing here can panic.

use super::{CATEGORIES, LANGUAGES, REGIONS, Settings, find_language, find_region};
use crate::{clock, keymap};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Larger files are refused as a whole.
pub const MAX_BYTES: usize = 4096;
const MAX_LINES: usize = 80;
/// Name of the file in the root of the boot volume.
pub const FILE_NAME: &str = "derpos.conf";

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn flag(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" | "1" | "on" => Some(true),
        "no" | "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

/// The settings as the text of the file.
pub fn to_text(s: &Settings) -> String {
    let layouts = keymap::layouts();
    let mut out = String::from("# DerpOS settings (key=value)\n");
    out += &format!("language={}\nregion={}\n", LANGUAGES[s.language].0, REGIONS[s.region].id);
    for (category, name) in CATEGORIES {
        if let Some(region) = s.formats[category as usize] {
            out += &format!("format.{name}={}\n", REGIONS[region].id);
        }
    }
    // the chosen order first, then the enabled layouts that have no place in it
    let ordered: Vec<usize> = s
        .layout_order
        .iter()
        .copied()
        .chain(0..layouts.len())
        .filter(|&i| i < layouts.len() && s.layouts >> i & 1 != 0)
        .fold(Vec::new(), |mut list, i| {
            if !list.contains(&i) {
                list.push(i);
            }
            list
        });
    let list: Vec<&str> = ordered.iter().map(|&i| layouts[i].code).collect();
    out += &format!("keyboard.layout={}\nkeyboard.layouts={}\n", layouts[s.layout].code, list.join(","));
    out += &format!("keyboard.shortcut={}\n", s.shortcut.name());
    out += &format!("timezone={}\nrtc={}\n", clock::zones::get(s.zone).name, if s.rtc_local { "local" } else { "utc" });
    let hours = match s.hour24 {
        Some(true) => "24",
        Some(false) => "12",
        None => "auto",
    };
    out += &format!("time.hours={hours}\ntime.auto={}\n", yes_no(s.auto_time));
    out += &format!("clock.weekday={}\nclock.date={}\n", yes_no(s.show_weekday), yes_no(s.show_date));
    out += &format!("clock.seconds={}\nclock.week={}\n", yes_no(s.show_seconds), yes_no(s.show_week));
    out
}

/// How many lines of a file were used and how many were ignored.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub applied: usize,
    pub ignored: usize,
}

/// Sets one key; false if the key is unknown or the value is not valid.
pub fn set_key(s: &mut Settings, key: &str, value: &str) -> bool {
    let layouts = keymap::layouts();
    match key {
        "language" => find_language(value).map(|v| s.language = v).is_some(),
        "region" => find_region(value).map(|v| s.region = v).is_some(),
        "keyboard.layout" => keymap::find(value).map(|v| s.layout = v).is_some(),
        "keyboard.layouts" => {
            let found: Option<Vec<usize>> = value.split(',').map(keymap::find).collect();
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
        "rtc" => matches!(value, "utc" | "local").then(|| s.rtc_local = value == "local").is_some(),
        "time.hours" => match value {
            "24" => Some(Some(true)),
            "12" => Some(Some(false)),
            "auto" => Some(None),
            _ => None,
        }
        .map(|v| s.hour24 = v)
        .is_some(),
        "time.auto" => flag(value).map(|v| s.auto_time = v).is_some(),
        "clock.weekday" => flag(value).map(|v| s.show_weekday = v).is_some(),
        "clock.date" => flag(value).map(|v| s.show_date = v).is_some(),
        "clock.seconds" => flag(value).map(|v| s.show_seconds = v).is_some(),
        "clock.week" => flag(value).map(|v| s.show_week = v).is_some(),
        _ => match key.strip_prefix("format.").and_then(|name| CATEGORIES.iter().find(|(_, n)| *n == name)) {
            Some((category, _)) => find_region(value).map(|v| s.formats[*category as usize] = Some(v)).is_some(),
            None => false,
        },
    }
}

/// Reads the text of a file into `s`. A file that is too large is refused as a whole.
pub fn parse(text: &[u8], s: &mut Settings) -> Result<Report, &'static str> {
    if text.len() > MAX_BYTES {
        return Err("settings file too large");
    }
    let text = String::from_utf8_lossy(text);
    let mut report = Report { applied: 0, ignored: 0 };
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if n >= MAX_LINES || line.len() > 200 {
            report.ignored += 1;
            continue;
        }
        let used = line.split_once('=').is_some_and(|(key, value)| set_key(s, key.trim(), value.trim()));
        if used {
            report.applied += 1;
        } else {
            report.ignored += 1;
        }
    }
    Ok(report)
}

/// Applies the text of a settings file to the running system.
pub fn load_text(text: &[u8]) -> Result<Report, &'static str> {
    let mut s = super::get();
    let report = parse(text, &mut s)?;
    super::set(s);
    Ok(report)
}

/// The boot volume: the first FAT32 volume with an `/EFI` folder.
fn boot_volume(writable: bool) -> Result<alloc::boxed::Box<dyn crate::fs::FileSystem>, &'static str> {
    for volume in crate::part::scan() {
        if let Ok(Some(mut fs)) = crate::fat32::mount(&volume, writable) {
            if fs.list("/EFI").is_ok() {
                return Ok(fs);
            }
        }
    }
    Err("no FAT32 boot volume found")
}

/// Reads `/derpos.conf` from the boot volume (read only) and applies it. `Ok(None)`: there is no file.
/// Call it while no volume is mounted by the shell.
pub fn load_boot_volume() -> Result<Option<Report>, &'static str> {
    let mut fs = boot_volume(false)?;
    match fs.read_file(&format!("/{FILE_NAME}")) {
        Ok(data) => {
            LOADED.store(true, core::sync::atomic::Ordering::Relaxed);
            load_text(&data).map(Some)
        }
        Err(_) => Ok(None),
    }
}

/// Was a settings file found on the boot volume at startup?
static LOADED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// True on the very first start: no settings file was loaded, and the boot volume can be written (so that what the
/// user chooses can be kept). A read-only or non-FAT32 boot volume never asks.
pub fn needs_first_setup() -> bool {
    if LOADED.load(core::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    match boot_volume(true) {
        Ok(mut fs) => fs.read_file(&format!("/{FILE_NAME}")).is_err(),
        Err(_) => false,
    }
}

/// Writes the settings to `/derpos.conf` on the boot volume. Needs a writable volume and none mounted by the
/// shell (two mounts of one volume would corrupt it): the caller checks that.
pub fn save_boot_volume() -> Result<(), &'static str> {
    let mut fs = boot_volume(true)?;
    fs.write_file(&format!("/{FILE_NAME}"), to_text(&super::get()).as_bytes())?;
    fs.sync()
}
