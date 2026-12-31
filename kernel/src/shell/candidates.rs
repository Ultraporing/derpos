//! What Tab can complete: the one table of command names, the sub-commands of the commands that have some, and
//! the arguments of a few (volumes, settings keys, time zones, keyboard layouts). File names come from one listing
//! of one directory of the mounted volume, nothing more is read.

use crate::files::Files;
use crate::fs::Kind;
use crate::session::{self, Right};
use alloc::string::String;
use alloc::vec::Vec;

/// Every command of the shell, the names `help` explains and the policy table decides on (`selftest` checks both).
pub const COMMANDS: &[&str] = &[
    "acpi",
    "alias",
    "backdoor",
    "beep",
    "bench",
    "cal",
    "callccp",
    "callyahu",
    "cat",
    "cd",
    "chvt",
    "clear",
    "cmp",
    "cp",
    "cpuinfo",
    "cpus",
    "crash",
    "crc32",
    "cut",
    "date",
    "dhcp",
    "display",
    "dns",
    "dos",
    #[cfg(feature = "linux-drivers")]
    "drivers",
    "ds",
    "du",
    "duress",
    "echo",
    "edit",
    "eject",
    "false",
    "fetch",
    "find",
    "fsck",
    "guest",
    "grep",
    "gui",
    "head",
    "help",
    "hexdump",
    "http",
    "https",
    "input",
    "install",
    "int3",
    "irq",
    "jobs",
    "kbd",
    "kill",
    "less",
    "limits",
    "linux",
    "locale",
    "location",
    "lock",
    "login",
    "logout",
    "ls",
    "lsblk",
    "lsos",
    "lspci",
    "lsusb",
    "mem",
    "memmap",
    "memtest",
    "mkdir",
    "mkfs",
    "more",
    "mount",
    "mux",
    "mv",
    "native",
    "net",
    "ntp",
    "passwd",
    "peek",
    "ping",
    "play",
    "poke",
    "power",
    "poweroff-acpi",
    "ps",
    "pwd",
    "reboot",
    "reg",
    "rev",
    "rm",
    "run",
    "schedbench",
    "scrub",
    "secureboot",
    "security",
    "selftest",
    "set",
    "settings",
    "sha256",
    "sha512",
    "shift",
    "shutdown",
    "sleep",
    "sleeptest",
    "sort",
    "sound",
    "source",
    "stat",
    "streamtone",
    "volume",
    "record",
    "sum",
    "tail",
    "tee",
    "test",
    "testreport",
    "threads",
    "threadtest",
    "timedatectl",
    "top",
    "touch",
    "trap",
    "true",
    "truncate",
    "firmware",
    "trust",
    "tty",
    "twoconn",
    "tz",
    "umount",
    "uniq",
    "unlock",
    "unset",
    "uptime",
    "user",
    "virt",
    "vmtest",
    "wait",
    "wc",
    "who",
    "whoami",
    "write",
];

/// Commands that `help` does not name (tests and aliases); every other entry of `COMMANDS` is in the help text.
pub const UNLISTED: &[&str] = &["dos", "drivers", "jobs", "location", "sleeptest", "threads", "virt", "vmtest"];

/// The words a command takes first.
pub fn sub_commands(command: &str) -> &'static [&'static str] {
    match command {
        "tz" => &["auto", "dst", "list", "rtc", "set"],
        "timedatectl" => &["list-timezones", "set-local-rtc", "set-ntp", "set-time", "set-timezone", "status"],
        "kbd" => &["disable", "enable", "list", "next", "set", "shortcut"],
        "settings" => &["get", "list", "load", "path", "reset", "save", "set"],
        "ntp" => &["auto", "off", "on", "server", "status", "sync"],
        "display" => &["linux", "mode", "modes", "selftest"],
        "power" => &["balanced", "boost", "performance", "powersave"],
        "duress" => &["off", "set"],
        "user" => &["add", "del", "list"],
        "locale" => &["format", "hours", "language", "list", "set", "show"],
        "bench" => &["algos", "disk", "list"],
        _ => &[],
    }
}

/// The words after a sub-command that takes one of a few.
fn sub_values(command: &str, sub: &str) -> &'static [&'static str] {
    match (command, sub) {
        ("tz", "rtc") => &["local", "utc"],
        ("tz", "dst" | "auto") | ("ntp", "auto") => &["off", "on"],
        ("ntp", "server") => &["add", "del", "list", "reset", "set"],
        ("kbd", "shortcut") => &["altshift", "both", "none", "supspace"],
        ("timedatectl", "set-local-rtc" | "set-ntp") => &["no", "yes"],
        ("locale", "hours") => &["12", "24", "auto"],
        _ => &[],
    }
}

/// Collects names that start with the typed part, at most `CAP` of them; the rest are only counted.
pub struct Found {
    pub names: Vec<(String, bool)>, // name, is a directory
    pub more: usize,
    /// Names match without regard to case (settings keys, zones, a FAT volume).
    pub any_case: bool,
}

pub const CAP: usize = 500;

impl Found {
    fn new(any_case: bool) -> Found {
        Found { names: Vec::new(), more: 0, any_case }
    }

    fn offer(&mut self, part: &str, name: &str, dir: bool) {
        let fits = match name.get(..part.len()) {
            Some(head) if self.any_case => head.eq_ignore_ascii_case(part),
            Some(head) => head == part,
            None => false,
        };
        if !fits {
            return;
        }
        if self.names.len() >= CAP {
            self.more += 1;
        } else {
            self.names.push((String::from(name), dir));
        }
    }

    fn offer_all(&mut self, part: &str, names: &[&str]) {
        names.iter().for_each(|n| self.offer(part, n, false));
    }
}

/// A command the session may not run is not offered (the policy lookup is a table and a lock, no disk access).
fn allowed(command: &str) -> bool {
    session::policy::right_for(command, "").is_none_or(|right| session::require(right).is_ok())
}

/// Command names.
pub fn commands(part: &str) -> Found {
    let mut found = Found::new(false);
    COMMANDS.iter().filter(|c| allowed(c)).for_each(|c| found.offer(part, c, false));
    found
}

/// Shell variables as `$NAME`.
pub fn variables(part: &str) -> Found {
    let mut found = Found::new(false);
    for name in crate::vars::variable_names() {
        found.offer(part, &alloc::format!("${name}"), false);
    }
    found
}

/// What follows `command` with the earlier arguments `before`; `None`: file names.
pub fn arguments(files: &Files, command: &str, before: &[String], part: &str) -> Option<Found> {
    let index = before.len();
    let first = before.first().map(String::as_str).unwrap_or("");
    let mut found = Found::new(true);
    match command {
        "mount" | "umount" | "unlock" | "lock" | "eject" | "mkfs" | "fsck" | "scrub" if !part.starts_with('-') => {
            volumes(files, &mut found, part)
        }
        "bench" if index == 0 => {
            found.offer_all(part, sub_commands(command));
            found.any_case = false;
            COMMANDS.iter().filter(|c| allowed(c)).for_each(|c| found.offer(part, c, false));
        }
        "bench" if first == "disk" => volumes(files, &mut found, part),
        "alias" if index == 0 && !part.starts_with('-') || index == 1 && first == "-d" => {
            volumes(files, &mut found, part)
        }
        "alias" => return Some(Found::new(true)),
        "settings" if index == 1 && matches!(first, "get" | "set") => {
            for key in crate::settings::keys::KEYS {
                found.offer(part, &alloc::format!("{}.{}", key.category, key.name), false);
            }
        }
        "tz" if index == 1 && first == "set" => zones(&mut found, part),
        "timedatectl" if index == 1 && first == "set-timezone" => zones(&mut found, part),
        "kbd" if index == 1 && matches!(first, "set" | "enable" | "disable") => {
            crate::keymap::layouts().iter().for_each(|l| found.offer(part, l.code, false));
        }
        "settings" if index == 1 && matches!(first, "save" | "load") => return None,
        "help" | "echo" | "set" | "unset" => {}
        _ if index == 0 && !sub_commands(command).is_empty() => found.offer_all(part, sub_commands(command)),
        _ if index == 1 && !sub_values(command, first).is_empty() => found.offer_all(part, sub_values(command, first)),
        _ if !sub_commands(command).is_empty() => {}
        _ => return None,
    }
    Some(found)
}

fn volumes(files: &Files, found: &mut Found, part: &str) {
    // the list as it is: no new look at the disks for a key press
    // names from disks are offered only when the shell reads them back as they are
    files.volume_list().iter().filter(|(name, _)| typeable(name)).for_each(|(name, _)| found.offer(part, name, false));
}

fn zones(found: &mut Found, part: &str) {
    crate::clock::zones::ZONES.iter().for_each(|z| found.offer(part, z.name, false));
}

/// The entries of one directory whose names start with `part`. Nothing without the right to files; hidden names
/// (a leading dot) only when the typed part starts with a dot; names that cannot be typed back are left out.
pub fn files(files: &mut Files, dir: &str, part: &str, scripts_only: bool) -> Found {
    let mut found = Found::new(false);
    if session::require(Right::Files).is_err() {
        return found;
    }
    let Some((entries, any_case)) = files.list_for_completion(if dir.is_empty() { "." } else { dir }) else {
        return found;
    };
    found.any_case = any_case;
    for entry in entries {
        let name = entry.name.as_str();
        if matches!(name, "." | "..") || (name.starts_with('.') && !part.starts_with('.')) || !typeable(name) {
            continue;
        }
        let dir = matches!(entry.kind, Kind::Directory);
        if scripts_only && !dir && !crate::script::is_script(name) {
            continue;
        }
        found.offer(part, name, dir);
    }
    found
}

/// A name the line editor takes as it is and the shell reads back as one word.
fn typeable(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && !matches!(c, '"' | '$'))
}
