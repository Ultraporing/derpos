//! `FILETIME`, `SYSTEMTIME`, time zones and the tick count.

use super::*;
use crate::clock::civil::{civil_from_days, days_in_month, days_of, weekday_of_days};
use crate::clock::{local, zones};

/// Seconds from 1601-01-01 to 1970-01-01.
const EPOCH: i64 = 11_644_473_600;
/// `FILETIME` counts units of 100 ns.
const PER_SECOND: i64 = 10_000_000;

/// The eight words of a `SYSTEMTIME`: year, month, weekday, day, hour, minute, second, milliseconds.
type SystemTime = [u16; 8];

fn from_file_time(time: i64) -> SystemTime {
    let seconds = time.div_euclid(PER_SECOND) - EPOCH;
    let (days, rest) = (seconds.div_euclid(86400), seconds.rem_euclid(86400));
    let (year, month, day) = civil_from_days(days);
    [
        year as u16,
        month as u16,
        weekday_of_days(days) as u16,
        day as u16,
        (rest / 3600) as u16,
        (rest / 60 % 60) as u16,
        (rest % 60) as u16,
        (time.rem_euclid(PER_SECOND) / 10_000) as u16,
    ]
}

fn to_file_time([year, month, _, day, hour, minute, second, milliseconds]: SystemTime) -> Option<i64> {
    let (year, month, day) = (year as i64, month as u32, day as u32);
    let dated = (1601..=30827).contains(&year) && (1..=12).contains(&month) && day >= 1;
    if !dated || day > days_in_month(year, month) || hour > 23 || minute > 59 || second > 59 || milliseconds > 999 {
        return None;
    }
    let seconds = days_of(year, month, day) * 86400 + (hour as i64 * 3600 + minute as i64 * 60 + second as i64);
    (seconds + EPOCH).checked_mul(PER_SECOND)?.checked_add(milliseconds as i64 * 10_000)
}

/// Now, as a `FILETIME`.
fn now() -> i64 {
    (crate::clock::unix_time() as i64 + EPOCH) * PER_SECOND
}

/// What the chosen time zone adds to UTC at that moment, in `FILETIME` units.
fn offset(time: i64) -> i64 {
    let zone = zones::get(local::zone_index());
    local::offset_at(zone, time / PER_SECOND - EPOCH).seconds * PER_SECOND
}

/// `StandardDate` and `DaylightDate` of a zone, as "the nth Sunday of a month" (5: the last); empty without a rule.
fn changes_of(zone: &zones::Zone) -> [SystemTime; 2] {
    let hours = zone.minutes / 60;
    // (month, week, local hour) of the start of daylight saving time and of its end
    let (start, end) = match zone.rule {
        zones::Rule::None => return [[0; 8]; 2],
        zones::Rule::Eu => ((3, 5, 1 + hours), (10, 5, 2 + hours)),
        zones::Rule::Us => ((3, 2, 2), (11, 1, 2)),
        zones::Rule::AuSouth => ((10, 1, 2), (4, 1, 3)),
        zones::Rule::Nz => ((9, 5, 2), (4, 1, 3)),
    };
    [end, start].map(|(month, week, hour): (u16, u16, i32)| [0, month, 0, week, hour.rem_euclid(24) as u16, 0, 0, 0])
}

impl Process {
    fn read_system_time(&mut self, address: u64) -> Option<SystemTime> {
        self.accessible(address, 16, false).then(|| unsafe { (address as *const SystemTime).read_unaligned() })
    }

    fn write_system_time(&mut self, address: u64, time: SystemTime) -> bool {
        let ok = self.accessible(address, 16, true);
        if ok {
            unsafe { (address as *mut SystemTime).write_unaligned(time) }
        }
        ok
    }

    fn read_file_time(&mut self, address: u64) -> Option<i64> {
        self.accessible(address, 8, false).then(|| self.peek64(address) as i64).filter(|&t| t >= 0)
    }

    /// `GetTimeZoneInformation`: 172 bytes; the dates of the changes are left empty.
    fn time_zone(&mut self, out: u64) -> u64 {
        if !self.accessible(out, 172, true) {
            self.win_error = 87;
            return 0xFFFF_FFFF;
        }
        let zone = zones::get(local::zone_index());
        let current = local::offset_at(zone, crate::clock::unix_time() as i64);
        let changes = zone.rule != zones::Rule::None;
        let mut data = [0u8; 172];
        data[0..4].copy_from_slice(&(-zone.minutes).to_le_bytes());
        for (at, name) in [(4, zone.std), (88, zone.dst)] {
            for (i, unit) in name.encode_utf16().take(31).enumerate() {
                data[at + i * 2..at + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        data[168..172].copy_from_slice(&(if changes { -60i32 } else { 0 }).to_le_bytes());
        // without the dates the C runtime takes it that there is no daylight saving
        for (at, date) in [68, 152].into_iter().zip(changes_of(zone)) {
            for (i, value) in date.into_iter().enumerate() {
                data[at + i * 2..at + i * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        // SAFETY: just checked
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out as *mut u8, 172) }
        match (changes, current.dst) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        }
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let invalid = |p: &mut Process| {
        p.win_error = 87;
        Done::Return(0)
    };
    let store = |p: &mut Process, address: u64, time: i64| match p.accessible(address, 8, true) {
        true => {
            p.store_qword(address, time as u64);
            Done::Return(1)
        }
        false => invalid(p),
    };
    match name {
        "FileTimeToSystemTime" => match p.read_file_time(a[0]) {
            Some(time) if p.write_system_time(a[1], from_file_time(time)) => Done::Return(1),
            _ => invalid(p),
        },
        "SystemTimeToFileTime" => match p.read_system_time(a[0]).and_then(to_file_time) {
            Some(time) => store(p, a[1], time),
            None => invalid(p),
        },
        "FileTimeToLocalFileTime" | "LocalFileTimeToFileTime" => match p.read_file_time(a[0]) {
            Some(time) => {
                let toward = if name.starts_with("FileTime") { 1 } else { -1 };
                store(p, a[1], time.saturating_add(toward * offset(time)))
            }
            None => invalid(p),
        },
        // SystemTimeToTzSpecificLocalTime(zone or NULL, &utc, &local): the chosen zone is used
        "SystemTimeToTzSpecificLocalTime" | "TzSpecificLocalTimeToSystemTime" => {
            let toward = if name.starts_with("SystemTime") { 1 } else { -1 };
            match p.read_system_time(a[1]).and_then(to_file_time) {
                Some(time) if p.write_system_time(a[2], from_file_time(time + toward * offset(time))) => {
                    Done::Return(1)
                }
                _ => invalid(p),
            }
        }
        "CompareFileTime" => match (p.read_file_time(a[0]), p.read_file_time(a[1])) {
            (Some(x), Some(y)) => Done::Return((x.cmp(&y) as i64) as u64),
            _ => invalid(p),
        },
        "GetSystemTime" | "GetLocalTime" => {
            let time = now();
            let time = if name == "GetLocalTime" { time + offset(time) } else { time };
            p.write_system_time(a[0], from_file_time(time));
            Done::Return(0)
        }
        "GetTimeZoneInformation" => Done::Return(p.time_zone(a[0])),
        "GetTickCount64" => Done::Return(cpu::ticks() * 1000 / cpu::TIMER_HZ),
        _ => Done::Next,
    }
}
