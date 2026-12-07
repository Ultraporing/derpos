//! `date`, `uptime` and `ntp`.

use crate::clock::civil::{self, Civil};
use crate::clock::{self, format, local};
use crate::{cpu, println, script};
use alloc::string::String;

const DEFAULT_FORMAT: &str = "%a %d %b %Y %T %Z";

/// `YYYY-MM-DD HH:MM[:SS]` (also with a `T` between date and time) as a date and time.
pub fn parse_datetime(text: &str) -> Option<Civil> {
    let (date, time) = text.trim().split_once([' ', 'T'])?;
    let number = |s: &str| s.trim().parse::<u32>().ok();
    let mut d = date.split('-');
    let (year, month, day) = (number(d.next()?)?, number(d.next()?)?, number(d.next()?)?);
    let mut t = time.split(':');
    let (hour, minute) = (number(t.next()?)?, number(t.next()?)?);
    let second = t.next().map_or(Some(0), number)?;
    if d.next().is_some() || t.next().is_some() {
        return None;
    }
    let c = Civil { year: year as i64, month, day, hour, minute, second };
    civil::to_unix(&c).map(|_| c)
}

fn show(pattern: &str, utc: i64, in_utc: bool) {
    let (c, offset) = if in_utc {
        (civil::from_unix(utc), local::Offset { seconds: 0, dst: false, abbreviation: "UTC" })
    } else {
        local::local(utc)
    };
    println!("{}", format::format(pattern, &c, &offset, utc));
}

/// `date [-u] [+FORMAT]`, `date [-u] -s "YYYY-MM-DD HH:MM[:SS]"`.
pub fn date(args: &str) {
    let words = crate::pipe::words(args);
    let (mut in_utc, mut pattern, mut set) = (false, None::<String>, None::<String>);
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-u" | "--utc" => in_utc = true,
            "-s" | "--set" => set = words.next(),
            w if w.starts_with('+') => pattern = Some(String::from(&w[1..])),
            _ => {
                println!("usage: date [-u] [+FORMAT] | date [-u] -s \"YYYY-MM-DD HH:MM[:SS]\"");
                script::fail();
                return;
            }
        }
    }
    if let Some(text) = set {
        return set_date(&text, in_utc);
    }
    match clock::now() {
        Some(utc) => show(pattern.as_deref().unwrap_or(DEFAULT_FORMAT), utc, in_utc),
        None => {
            println!("the clock does not work");
            script::fail();
        }
    }
}

fn set_date(text: &str, in_utc: bool) {
    let Some(wall) = parse_datetime(text).and_then(|c| civil::to_unix(&c)) else {
        println!("date: use YYYY-MM-DD HH:MM[:SS], for example \"2026-12-07 14:30\"");
        script::fail();
        return;
    };
    let utc = if in_utc { wall } else { local::local_to_utc(clock::zones::get(local::zone_index()), wall) };
    match clock::set_time(utc) {
        Ok(()) => show(DEFAULT_FORMAT, utc, in_utc),
        Err(e) => {
            println!("date: {e}");
            script::fail();
        }
    }
}

/// `uptime`: the time since boot (the tick counter is the monotonic source).
pub fn uptime() {
    let ticks = cpu::ticks();
    let s = ticks / cpu::TIMER_HZ;
    let now = clock::now().map(|t| format::format("%T", &local::local(t).0, &local::local(t).1, t)).unwrap_or_default();
    println!("{now} up {}:{:02}:{:02} ({ticks} ticks)", s / 3600, s / 60 % 60, s % 60);
}

/// `ntp [sync [server]] | ntp on|off`: sets the clock over the network (SNTP) and stores the automatic flag.
pub fn ntp(args: &str) {
    let words = crate::pipe::words(args);
    let words: alloc::vec::Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => println!("automatic time: {}", if crate::settings::get().auto_time { "on" } else { "off" }),
        ["on"] | ["off"] => {
            let on = words[0] == "on";
            crate::settings::update(|s| s.auto_time = on);
            println!("automatic time: {} (it is not run by itself yet: use `ntp sync`)", words[0]);
        }
        ["sync", rest @ ..] if rest.len() <= 1 => {
            let server = rest.first().copied().unwrap_or(clock::sntp::DEFAULT_SERVER);
            match clock::sntp::query(server).and_then(|utc| {
                let before = clock::now();
                clock::set_time(utc).map(|()| (utc, before)).map_err(String::from)
            }) {
                Ok((utc, before)) => {
                    show(DEFAULT_FORMAT, utc, false);
                    if let Some(old) = before {
                        println!("ntp: {server}, the clock was {} s off", utc - old);
                    }
                }
                Err(e) => {
                    println!("ntp: {e}");
                    script::fail();
                }
            }
        }
        _ => {
            println!("usage: ntp [sync [server] | on | off]");
            script::fail();
        }
    }
}
