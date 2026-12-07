//! The battery backed clock (CMOS RTC), read as UTC.

use crate::cpu::{inb, outb};

fn register(index: u8) -> u8 {
    outb(0x70, index);
    inb(0x71)
}

fn updating() -> bool {
    register(0x0A) & 0x80 != 0
}

/// Seconds since 1970-01-01, or 0 if the clock looks broken.
pub fn unix_time() -> u64 {
    // read twice until two reads agree, so an update in between does no harm
    let read = || {
        while updating() {}
        [0, 2, 4, 7, 8, 9, 0x32].map(register)
    };
    let (mut now, mut again) = (read(), read());
    for _ in 0..4 {
        if now == again {
            break;
        }
        (now, again) = (again, read());
    }
    let binary = register(0x0B) & 4 != 0;
    let value = |v: u8| if binary { v as u64 } else { (v >> 4) as u64 * 10 + (v & 15) as u64 };
    let [second, minute, hour, day, month, year, century] = now;
    let pm = hour & 0x80 != 0 && register(0x0B) & 2 == 0;
    let mut hours = value(hour & 0x7F);
    if pm {
        hours = hours % 12 + 12;
    } else if register(0x0B) & 2 == 0 && hours == 12 {
        hours = 0;
    }
    let century = value(century);
    let year = if (19..=21).contains(&century) { century * 100 + value(year) } else { 2000 + value(year) };
    let (month, day) = (value(month), value(day));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 2000 {
        return 0;
    }
    // days from civil date (proleptic Gregorian)
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    days * 86400 + hours * 3600 + value(minute) * 60 + value(second)
}

/// Year, month, day, hour, minute, second (UTC) of a time in seconds since 1970.
pub fn civil(t: u64) -> (u32, u32, u32, u32, u32, u32) {
    let (days, secs) = ((t / 86400) as i64, (t % 86400) as u32);
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + (month <= 2) as i64) as u32;
    (year, month, day, secs / 3600, secs % 3600 / 60, secs % 60)
}

/// The time as FAT and exFAT store it: date in the upper 16 bits, time in the lower
/// (UTC, as the machine has no time zone setting). Without a working clock: 2026-01-01.
pub fn dos_stamp() -> u32 {
    let t = unix_time();
    if t == 0 {
        return 0x5C21_0000;
    }
    let (year, month, day, hour, minute, second) = civil(t);
    if !(1980..=2107).contains(&year) {
        return 0x5C21_0000;
    }
    ((year - 1980) << 9 | month << 5 | day) << 16 | hour << 11 | minute << 5 | second / 2
}
