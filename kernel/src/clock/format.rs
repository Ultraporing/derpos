//! `strftime`-like formatting of a time. Names of days and months follow the language setting (`i18n`: English,
//! German; other languages get the English names).

use super::civil::{self, Civil};
use super::local::Offset;
use crate::i18n;
use alloc::format;
use alloc::string::String;

pub fn weekday(c: &Civil) -> u32 {
    civil::weekday_of_days(civil::days_from_civil(c.year, c.month, c.day).unwrap_or(0))
}

/// `+0530` or `-0800`; with `colon` `+05:30`.
pub fn offset_text(seconds: i64, colon: bool) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.abs() / 60;
    let (h, m) = (minutes / 60, minutes % 60);
    if colon { format!("{sign}{h:02}:{m:02}") } else { format!("{sign}{h:02}{m:02}") }
}

/// Formats `c` (the wall clock) with the directives of `date +FORMAT`: %Y %y %m %d %e %H %I %M %S %p %a %A %b %B %h
/// %j %u %w %Z %z %s %F %T %R %D %c %n %t %%. `utc` is the instant, for %s. Unknown directives stay as typed.
pub fn format(pattern: &str, c: &Civil, offset: &Offset, utc: i64) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(d) = chars.next() else {
            out.push('%');
            break;
        };
        let wd = weekday(c) as usize;
        let hour12 = if c.hour % 12 == 0 { 12 } else { c.hour % 12 };
        let text = match d {
            'Y' => format!("{}", c.year),
            'y' => format!("{:02}", c.year % 100),
            'm' => format!("{:02}", c.month),
            'd' => format!("{:02}", c.day),
            'e' => format!("{:2}", c.day),
            'H' => format!("{:02}", c.hour),
            'I' => format!("{hour12:02}"),
            'M' => format!("{:02}", c.minute),
            'S' => format!("{:02}", c.second),
            'p' => String::from(if c.hour < 12 { "AM" } else { "PM" }),
            'a' => String::from(i18n::weekday(wd as u32, true)),
            'A' => String::from(i18n::weekday(wd as u32, false)),
            'b' | 'h' => String::from(i18n::month(c.month, true)),
            'B' => String::from(i18n::month(c.month, false)),
            'j' => format!("{:03}", civil::day_of_year(c.year, c.month, c.day)),
            'u' => format!("{}", if wd == 0 { 7 } else { wd }),
            'w' => format!("{wd}"),
            'Z' => String::from(offset.abbreviation),
            'z' => offset_text(offset.seconds, false),
            's' => format!("{utc}"),
            'F' => format!("{}-{:02}-{:02}", c.year, c.month, c.day),
            'T' => format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second),
            'R' => format!("{:02}:{:02}", c.hour, c.minute),
            'D' => format!("{:02}/{:02}/{:02}", c.month, c.day, c.year % 100),
            'c' => format("%a %b %e %H:%M:%S %Y", c, offset, utc),
            'n' => String::from("\n"),
            't' => String::from("\t"),
            '%' => String::from("%"),
            other => format!("%{other}"),
        };
        out.push_str(&text);
    }
    out
}
