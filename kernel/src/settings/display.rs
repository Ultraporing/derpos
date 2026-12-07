//! Text for the clock and numbers as the settings want them (for the taskbar and the shell).

use super::regions::DateOrder;
use super::{Category, Settings, get};
use crate::clock::civil::Civil;
use crate::clock::format::WEEKDAYS;
use alloc::format;
use alloc::string::String;

/// `14:05:09` or `2:05:09 PM`; seconds only if the settings show them.
pub fn time_text(settings: &Settings, c: &Civil) -> String {
    let seconds = if settings.show_seconds { format!(":{:02}", c.second) } else { String::new() };
    if settings.is_hour24() {
        format!("{:02}:{:02}{seconds}", c.hour, c.minute)
    } else {
        let hour = if c.hour % 12 == 0 { 12 } else { c.hour % 12 };
        format!("{hour}:{:02}{seconds} {}", c.minute, if c.hour < 12 { "AM" } else { "PM" })
    }
}

/// `07.12.2026`, `12/07/2026` or `2026-12-07`, by the date format of the settings.
pub fn date_text(settings: &Settings, c: &Civil) -> String {
    let region = settings.region_for(Category::Dates);
    let s = region.date_separator;
    match region.date_order {
        DateOrder::Dmy => format!("{:02}{s}{:02}{s}{}", c.day, c.month, c.year),
        DateOrder::Mdy => format!("{:02}{s}{:02}{s}{}", c.month, c.day, c.year),
        DateOrder::Ymd => format!("{}{s}{:02}{s}{:02}", c.year, c.month, c.day),
    }
}

/// The clock of the taskbar for an instant, with the parts the settings ask for: `Mon 07.12.2026 14:05`.
pub fn clock_text_at(settings: &Settings, utc: i64) -> String {
    let (c, _) = crate::clock::local::local(utc);
    let mut parts = alloc::vec::Vec::new();
    if settings.show_weekday {
        let wd = crate::clock::format::weekday(&c) as usize;
        parts.push(String::from(&WEEKDAYS[wd][..3]));
    }
    if settings.show_date {
        parts.push(date_text(settings, &c));
    }
    parts.push(time_text(settings, &c));
    parts.join(" ")
}

/// The current local time as the taskbar shows it; empty if the clock does not work.
pub fn clock_text() -> String {
    match crate::clock::now() {
        Some(t) => clock_text_at(&get(), t),
        None => String::new(),
    }
}

/// A number with a fixed count of decimals, `value` scaled by 10^decimals (12345 with 2: 123,45), with the
/// separators of the number format.
pub fn format_number(settings: &Settings, value: i64, decimals: u32) -> String {
    let region = settings.region_for(Category::Numbers);
    let scale = 10u64.pow(decimals.min(9));
    let magnitude = value.unsigned_abs();
    let digits = format!("{}", magnitude / scale);
    let mut out = String::new();
    if value < 0 {
        out.push('-');
    }
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(region.group);
        }
        out.push(d);
    }
    if decimals > 0 {
        out.push(region.decimal);
        out.push_str(&format!("{:0width$}", magnitude % scale, width = decimals.min(9) as usize));
    }
    out
}

/// An amount of money in cents, with the currency of the currency format: `1.234,50 €` or `$1,234.50`.
pub fn format_currency(settings: &Settings, cents: i64) -> String {
    let region = settings.region_for(Category::Currency);
    let number = format_number(settings, cents, 2);
    if region.currency_after {
        format!("{number} {}", region.currency_symbol)
    } else {
        format!("{}{number}", region.currency_symbol)
    }
}
