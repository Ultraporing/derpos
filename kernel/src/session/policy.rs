//! What a command needs. This is the ONE place that lists what works without a login: every command that is not
//! named here needs a session (so new commands are closed by default). The shell's dispatcher asks `allow` for
//! every command of a line, scripts and the desktop's terminals included.

use super::Right;
use crate::{println, script};
use alloc::string::String;

/// Commands that work without a session whatever their arguments: information, the login itself, power.
pub const OPEN: &[&str] = &[
    "",
    "help",
    "lsblk",
    "login",
    "logout",
    "whoami",
    "tty",
    "chvt",
    "security",
    "secureboot",
    "cpus",
    "threads",
    "top",
    "mem",
    "memtest",
    "memmap",
    "selftest",
    "input",
    "clear",
    "echo",
    "set",
    "unset",
    "true",
    "false",
    "sleep",
    "wait",
    "uptime",
    "cal",
    "lspci",
    "lsusb",
    "irq",
    "acpi",
    "threadtest",
    "sleeptest",
    "schedbench",
    "sound",
    "beep",
    "bench",
    "shutdown",
    "reboot",
    "poweroff-acpi",
];

/// The right a command line needs; `None` if it works without a session.
pub fn right_for(command: &str, args: &str) -> Option<Right> {
    // reads disks without a file system in between: like mounting them
    if command == "bench" && crate::pipe::words(args).first().is_some_and(|w| w == "disk") {
        return Some(Right::Mount);
    }
    if OPEN.contains(&command) {
        return None;
    }
    let words = crate::pipe::words(args);
    let first = words.first().map(String::as_str).unwrap_or("");
    // the read-only forms of the clock, locale and keyboard commands
    let read_only = match command {
        "date" => words.iter().all(|w| w == "-u" || w.starts_with('+')),
        "tz" => matches!(first, "" | "list"),
        "timedatectl" => matches!(first, "" | "status" | "list-timezones"),
        "locale" => matches!(first, "" | "show" | "list"),
        "kbd" => matches!(first, "" | "list"),
        "volume" => first.is_empty(),
        "settings" => matches!(first, "" | "get" | "list" | "path"),
        "display" => matches!(first, "" | "modes"),
        "alias" | "limits" | "power" => first.is_empty(),
        _ => false,
    };
    if read_only {
        return None;
    }
    Some(match command {
        "date" | "tz" | "timedatectl" | "locale" | "kbd" | "settings" | "display" | "alias" | "limits" | "power"
        | "int3" | "crash" => Right::Config,
        "mount" | "mkfs" | "fsck" | "scrub" | "unlock" | "lock" | "eject" => Right::Mount,
        "install" => Right::Account,
        "run" | "ps" | "jobs" | "kill" => Right::Run,
        "ds" | "source" => Right::Script,
        _ if script::is_script(command) => Right::Script,
        "gui" => Right::Desktop,
        "ntp" | "location" | "net" | "ping" | "dns" | "http" | "https" | "fetch" | "twoconn" | "trust" | "dhcp" => {
            Right::Network
        }
        "user" | "passwd" | "duress" => Right::Account,
        "record" | "volume" => Right::Audio,
        // everything else is a file command (or unknown): edit writes files, less and more read them, all need the file right
        _ => Right::Files,
    })
}

/// Checks one command. A refusal prints why and marks the command as failed, so scripts stop.
pub fn allow(command: &str, args: &str) -> bool {
    let Some(right) = right_for(command, args) else { return true };
    refuse_unless(right)
}

/// Checks every command of a line (the segments of a pipeline); a redirect writes a file and needs that right.
pub fn allow_line(segments: &[&str]) -> bool {
    for (n, segment) in segments.iter().enumerate() {
        let (text, redirect) =
            if n + 1 == segments.len() { crate::pipe::split_redirect(segment) } else { (*segment, None) };
        let text = text.trim();
        let (command, args) = text.split_once(' ').unwrap_or((text, ""));
        if !allow(command, args) || (redirect.is_some() && !refuse_unless(Right::Files)) {
            return false;
        }
    }
    true
}

/// Needs a session for `right`: prints the refusal if there is none.
pub fn refuse_unless(right: Right) -> bool {
    match super::require(right) {
        Ok(()) => true,
        Err(refusal) => {
            println!("{refusal}");
            script::fail();
            false
        }
    }
}

/// Checks of the table, for `selftest`.
pub fn selftest() -> bool {
    let needs = |c: &str, a: &str| right_for(c, a);
    needs("help", "").is_none()
        && needs("date", "-u +%F").is_none()
        && needs("date", "-s \"2026-01-01 00:00\"") == Some(Right::Config)
        && needs("tz", "set UTC") == Some(Right::Config)
        && needs("settings", "save") == Some(Right::Config)
        && needs("mount", "d0p1 -w") == Some(Right::Mount)
        && needs("alias", "").is_none()
        && needs("alias", "d0p1 Games") == Some(Right::Config)
        && needs("run", "x.exe") == Some(Right::Run)
        && needs("./x.ds", "") == Some(Right::Script)
        && needs("gui", "") == Some(Right::Desktop)
        && needs("ls", "") == Some(Right::Files)
        && needs("edit", "x.txt") == Some(Right::Files)
        && needs("less", "x.txt") == Some(Right::Files)
        && needs("more", "") == Some(Right::Files)
        && needs("nosuchcommand", "") == Some(Right::Files)
        && needs("duress", "set") == Some(Right::Account)
        && needs("record", "x.wav 5") == Some(Right::Audio)
        && needs("volume", "").is_none()
        && needs("volume", "50") == Some(Right::Audio)
        && needs("shutdown", "").is_none()
}
