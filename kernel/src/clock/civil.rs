//! Calendar arithmetic: civil date <-> days since 1970-01-01 (proleptic Gregorian), no floats, checked.

/// A date and time of day, as people read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

pub const MIN_YEAR: i64 = 1970;
pub const MAX_YEAR: i64 = 9999;

pub fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 of a date; `None` for an impossible date or a year outside 1970..=9999.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    Some(days_of(year, month, day))
}

/// The same for any year, without looking whether the date exists.
pub fn days_of(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The date of a day number (days since 1970-01-01; negative days are before 1970).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days.clamp(-1 << 40, 1 << 40) + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (month <= 2) as i64, month, day)
}

/// Seconds since 1970-01-01 00:00:00 of a date and time (UTC or any wall clock); `None` if impossible.
pub fn to_unix(c: &Civil) -> Option<i64> {
    if c.hour > 23 || c.minute > 59 || c.second > 59 {
        return None;
    }
    let secs = (c.hour * 3600 + c.minute * 60 + c.second) as i64;
    days_from_civil(c.year, c.month, c.day)?.checked_mul(86400)?.checked_add(secs)
}

/// The date and time of a count of seconds since 1970 (any value, also negative, is accepted).
pub fn from_unix(t: i64) -> Civil {
    let t = t.clamp(-1 << 50, 1 << 50);
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400) as u32);
    let (year, month, day) = civil_from_days(days);
    Civil { year, month, day, hour: secs / 3600, minute: secs % 3600 / 60, second: secs % 60 }
}

/// Day of the week of a day number: 0 is Sunday (1970-01-01 was a Thursday).
pub fn weekday_of_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// 1-based day of the year.
pub fn day_of_year(year: i64, month: u32, day: u32) -> u32 {
    (1..month).map(|m| days_in_month(year, m)).sum::<u32>() + day
}

/// Day number of the `week`th `weekday` (0 = Sunday) of a month; week 5 means the last one.
pub fn nth_weekday(year: i64, month: u32, week: u32, weekday: u32) -> i64 {
    let first = days_from_civil(year, month, 1).unwrap_or(0);
    let mut day = first + (weekday as i64 - weekday_of_days(first) as i64).rem_euclid(7);
    if week >= 5 {
        let last = first + days_in_month(year, month) as i64 - 1;
        while day + 7 <= last {
            day += 7;
        }
        day
    } else {
        day + 7 * (week.max(1) as i64 - 1)
    }
}

/// The tuple form (UTC) used by the file systems and the shell.
pub fn civil(t: u64) -> (u32, u32, u32, u32, u32, u32) {
    let c = from_unix(i64::try_from(t).unwrap_or(i64::MAX));
    (c.year as u32, c.month, c.day, c.hour, c.minute, c.second)
}
