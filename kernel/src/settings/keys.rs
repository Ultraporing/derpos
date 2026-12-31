//! The names of all settings. A setting is `Category.Key` (`DateTime.Timezone`, written in `derpos.conf` under
//! a `[DateTime]` heading); names are CamelCase and not case sensitive when read. Older files had flat keys
//! (`timezone=...`, `keyboard.layouts=...`): those `legacy` names, and the short `alias` names of the shell,
//! are still understood. This table also gives the allowed values and the current value of a key as text.

use super::{CATEGORIES, LANGUAGES, REGIONS, Settings};
use crate::{clock, keymap};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Key {
    pub category: &'static str,
    pub name: &'static str,
    /// The key of the old flat file format; the code below works with this name.
    pub legacy: &'static str,
    /// The short name that `settings get/set` also take.
    pub alias: &'static str,
    /// The allowed values, for people.
    pub help: &'static str,
}

const fn k(
    category: &'static str,
    name: &'static str,
    legacy: &'static str,
    alias: &'static str,
    help: &'static str,
) -> Key {
    Key { category, name, legacy, alias, help }
}

/// The categories in file order.
pub const CATEGORY_NAMES: [&str; 8] =
    ["Region", "Keyboard", "DateTime", "Clock", "Display", "Storage", "Autostart", "Security"];

pub const KEYS: &[Key] = &[
    k("Region", "Language", "language", "language", "a language code (locale list)"),
    k("Region", "Region", "region", "region", "a region like de_DE (locale list)"),
    k("Region", "Numbers", "format.numbers", "numbers", "a region, or default"),
    k("Region", "Dates", "format.dates", "dates", "a region, or default"),
    k("Region", "Time", "format.time", "time", "a region, or default"),
    k("Region", "Currency", "format.currency", "currency", "a region, or default"),
    k("Region", "Units", "format.units", "units", "a region, or default"),
    k("Region", "FirstWeekday", "format.weekday", "first_weekday", "a region, or default (first day of the week)"),
    k("Keyboard", "Layout", "keyboard.layout", "layout", "the active layout code (kbd list)"),
    k(
        "Keyboard",
        "Layouts",
        "keyboard.layouts",
        "layouts",
        "layout codes separated by commas, those the shortcut switches between",
    ),
    k("Keyboard", "SwitchShortcut", "keyboard.shortcut", "shortcut", "altshift, supspace, both or none"),
    k(
        "Keyboard",
        "RepeatDelay",
        "keyboard.repeat_delay",
        "repeat_delay",
        "250, 500, 750 or 1000: milliseconds a held key waits before it repeats (PS/2 and USB)",
    ),
    k("Keyboard", "RepeatRate", "keyboard.repeat_rate", "repeat_rate", "2 to 30: repeats per second of a held key"),
    k("DateTime", "Timezone", "timezone", "zone", "a zone name like Europe/Berlin (tz list)"),
    k("DateTime", "AutoZone", "timezone.auto", "auto_zone", "yes or no (stored only: there is no location service)"),
    k("DateTime", "DstAuto", "timezone.dst", "dst", "yes or no: follow the zone's daylight saving rule"),
    k("DateTime", "RtcLocal", "rtc", "rtc", "yes: the hardware clock keeps local time (Windows), no: UTC (Linux)"),
    k("DateTime", "AutoTime", "time.auto", "auto_time", "yes or no: set the clock from the time servers"),
    k(
        "DateTime",
        "TimeServers",
        "time.servers",
        "ntp.servers",
        "up to 4 names or addresses (name[:port]) separated by commas, or default",
    ),
    k("DateTime", "Hour24", "time.hours", "hour24", "yes (24 hour clock), no (AM/PM) or auto (as the region says)"),
    k("Clock", "ShowWeekday", "clock.weekday", "weekday", "yes or no: the weekday in the taskbar clock"),
    k("Clock", "ShowDate", "clock.date", "date", "yes or no: the date in the taskbar clock"),
    k("Clock", "ShowSeconds", "clock.seconds", "seconds", "yes or no: seconds in the taskbar clock"),
    k("Clock", "ShowWeek", "clock.week", "week", "yes or no: the ISO week number in the taskbar clock"),
    k("Display", "Rotation", "display.rotation", "rotation", "0, 90, 180 or 270: the picture turned clockwise"),
    k("Display", "Zoom", "display.zoom", "zoom", "100, 125, 150, 175 or 200 percent, as far as the screen has room"),
    k("Display", "Colors", "display.colors", "colors", "yes or no: colored ls, grep, command line and file views"),
    k("Display", "ColorTheme", "display.theme", "color_theme", "default or high-contrast: the colors of highlighting"),
    k("Display", "DesktopTheme", "display.desktop", "desktop_theme", "classic or rat: the look of the desktop"),
    k(
        "Storage",
        "Mount",
        "storage.mount",
        "mount",
        "volumes as `mount` takes them (alias or d1p1; maybe a mount point path; -w for read-write), up to 8 separated by commas, or none",
    ),
    k(
        "Storage",
        "SecureDelete",
        "storage.secure_delete",
        "secure_delete",
        "up to 8 paths of DerpFS volumes (/keys or /notes/diary.txt) separated by commas, or none: what is \
         rewritten or removed there is erased (derpos.users and derpos.conf always are)",
    ),
    k(
        "Autostart",
        "Enabled",
        "autostart.enabled",
        "autostart",
        "yes or no: run boot.ds, terminal.ds and gui.ds of the boot volume",
    ),
    k(
        "Autostart",
        "Limit",
        "autostart.limit",
        "autostart_limit",
        "1 to 1000000: most steps one autostart script may run",
    ),
    k(
        "Security",
        "PerfEventParanoid",
        "security.perf_event_paranoid",
        "perf_event_paranoid",
        "-1 to 3, as Linux: 2 (default) programs count only themselves, 0 also whole CPUs",
    ),
    k("Power", "Profile", "power.profile", "power_profile", "performance, balanced or powersave: speed against power"),
    k("Power", "Boost", "power.boost", "boost", "yes or no: the processor may use turbo/boost frequencies"),
];

/// The category with this name (any case).
pub fn category(name: &str) -> Option<&'static str> {
    CATEGORY_NAMES.iter().copied().find(|c| c.eq_ignore_ascii_case(name.trim()))
}

fn in_category(section: &str, name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.category.eq_ignore_ascii_case(section) && k.name.eq_ignore_ascii_case(name))
}

/// The key meant by `name`: `Category.Key`, a key name that is unique, an old flat name or a short alias. Inside
/// a `[section]` of a file the key is looked for there first.
pub fn find(name: &str, section: Option<&str>) -> Option<&'static Key> {
    let name = name.trim();
    if let Some(found) = section.and_then(|s| in_category(s, name)) {
        return Some(found);
    }
    if let Some(found) = name.split_once('.').and_then(|(c, n)| in_category(c, n)) {
        return Some(found);
    }
    KEYS.iter().find(|k| k.name.eq_ignore_ascii_case(name) || k.legacy.eq_ignore_ascii_case(name) || k.alias == name)
}

fn yes_no(value: bool) -> String {
    String::from(if value { "yes" } else { "no" })
}

/// The current value of a key as it is written in the file.
pub fn value_of(s: &Settings, key: &Key) -> String {
    let layouts = keymap::layouts();
    match key.legacy {
        "language" => String::from(LANGUAGES[s.language.min(LANGUAGES.len() - 1)].0),
        "region" => String::from(REGIONS[s.region.min(REGIONS.len() - 1)].id),
        "keyboard.layout" => String::from(layouts[s.layout.min(layouts.len() - 1)].code),
        "keyboard.layouts" => {
            // the chosen order first, then the enabled layouts that have no place in it
            let mut order: Vec<usize> = Vec::new();
            for i in s.layout_order.iter().copied().chain(0..layouts.len()) {
                if i < layouts.len() && s.layouts >> i & 1 != 0 && !order.contains(&i) {
                    order.push(i);
                }
            }
            let list: Vec<&str> = order.iter().map(|&i| layouts[i].code).collect();
            list.join(",")
        }
        "keyboard.shortcut" => String::from(s.shortcut.name()),
        "keyboard.repeat_delay" => format!("{}", s.repeat_delay),
        "keyboard.repeat_rate" => format!("{}", s.repeat_rate),
        "timezone" => String::from(clock::zones::get(s.zone).name),
        "timezone.auto" => yes_no(s.auto_zone),
        "timezone.dst" => yes_no(s.dst_auto),
        "rtc" => yes_no(s.rtc_local),
        "time.hours" => String::from(match s.hour24 {
            Some(true) => "yes",
            Some(false) => "no",
            None => "auto",
        }),
        "time.auto" => yes_no(s.auto_time),
        "time.servers" => s.time_servers.join(","),
        "clock.weekday" => yes_no(s.show_weekday),
        "clock.date" => yes_no(s.show_date),
        "clock.seconds" => yes_no(s.show_seconds),
        "clock.week" => yes_no(s.show_week),
        "display.rotation" => format!("{}", u32::from(s.display.turns) * 90),
        "display.zoom" => format!("{}", s.display.zoom),
        "display.colors" => yes_no(s.colors),
        "display.theme" => String::from(crate::highlight::THEMES[(s.color_theme as usize).min(1)]),
        "display.desktop" => String::from(crate::gui::theme::THEMES[(s.desktop_theme as usize).min(1)]),
        "autostart.enabled" => yes_no(s.autostart),
        "autostart.limit" => format!("{}", s.autostart_limit),
        "security.perf_event_paranoid" => format!("{}", s.perf_paranoid),
        "power.profile" => String::from(s.power_profile.name()),
        "power.boost" => yes_no(s.power_boost),
        "storage.mount" => String::from(if s.mount.is_empty() { "none" } else { &s.mount }),
        "storage.secure_delete" => {
            if s.secure_delete.is_empty() {
                String::from("none")
            } else {
                s.secure_delete.join(",")
            }
        }
        other => {
            let name = other.strip_prefix("format.").unwrap_or("");
            match CATEGORIES.iter().find(|(_, n)| *n == name) {
                Some((c, _)) => match s.formats[*c as usize] {
                    Some(r) => String::from(REGIONS[r.min(REGIONS.len() - 1)].id),
                    None => String::from("default"),
                },
                None => String::new(),
            }
        }
    }
}

/// All keys with their values.
pub fn lines(s: &Settings) -> Vec<(&'static Key, String)> {
    KEYS.iter().map(|k| (k, value_of(s, k))).collect()
}

/// `Category.Key = value` and the allowed values, for `settings list`.
pub fn list_line(s: &Settings, key: &Key) -> String {
    format!("{}.{} = {}\n    {}", key.category, key.name, value_of(s, key), key.help)
}
