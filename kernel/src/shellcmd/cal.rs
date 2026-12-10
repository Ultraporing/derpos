//! `cal`: a month as a calendar, with the names of the language setting and the first weekday of the region.

use crate::clock::civil;
use crate::settings::{self, Category};
use crate::{clock, i18n, print, println, script};
use alloc::string::String;
use alloc::vec::Vec;

/// Days of a month (1 to 12) of a year of the Gregorian calendar.
fn days_in(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The lines of the calendar of a month: a heading, the weekday row, up to six weeks. `first` is the weekday the
/// weeks start with (0 Sunday, 1 Monday), `today` the day to mark with a `*` in front.
pub fn lines(year: i64, month: u32, first: u32, today: Option<u32>) -> Vec<String> {
    let mut out = Vec::new();
    let title = alloc::format!("{} {year}", i18n::month(month, false));
    let pad = 22usize.saturating_sub(crate::text::columns(&title)) / 2;
    out.push(alloc::format!("{:pad$}{title}", ""));
    let mut head = String::new();
    for k in 0..7 {
        let name = i18n::weekday((first + k) % 7, true);
        let short: String = name.chars().take(2).collect();
        head.push_str(&alloc::format!(" {short:>2}"));
    }
    out.push(head);
    let Some(start) = civil::days_from_civil(year, month, 1) else { return out };
    let lead = (civil::weekday_of_days(start) + 7 - first % 7) % 7;
    let mut row = "   ".repeat(lead as usize);
    let mut column = lead;
    for day in 1..=days_in(year, month) {
        if today == Some(day) {
            row.push_str(&alloc::format!("{:>3}", alloc::format!("*{day}")));
        } else {
            row.push_str(&alloc::format!(" {day:>2}"));
        }
        column += 1;
        if column == 7 {
            out.push(core::mem::take(&mut row));
            column = 0;
        }
    }
    if !row.is_empty() {
        out.push(row);
    }
    out
}

/// `cal [month [year]]`: this month, or another one.
pub fn cal(args: &str) {
    let words = crate::pipe::words(args);
    let now = clock::now().map(|t| clock::local::local(t).0);
    let (this_year, this_month, this_day) = now.as_ref().map_or((2026, 1, 0), |c| (c.year, c.month, c.day));
    let number = |w: &String| w.parse::<i64>().ok();
    let (month, year) = match words.as_slice() {
        [] => (i64::from(this_month), this_year),
        [m] => (number(m).unwrap_or(0), this_year),
        [m, y] => (number(m).unwrap_or(0), number(y).unwrap_or(0)),
        _ => (0, 0),
    };
    if !(1..=12).contains(&month) || !(1..=9999).contains(&year) {
        println!("usage: cal [month [year]]  (month 1-12, year 1-9999)");
        return script::fail();
    }
    let month = month as u32;
    let first = u32::from(settings::get().region_for(Category::FirstWeekday).first_weekday);
    let today = (now.is_some() && year == this_year && month == this_month).then_some(this_day);
    for line in lines(year, month, first, today) {
        print!("{line}\n");
    }
}
