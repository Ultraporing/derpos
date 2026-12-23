//! The CMOS clock of a PC (ports 0x70/0x71): the host's time in UTC, BCD, 24 hours.

use super::Machine;

fn bcd(n: i64) -> u8 {
    (n / 10 * 16 + n % 10) as u8
}

/// (year, month, day) of a day counted from 1970-01-01.
fn date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// The registers in which a PC BIOS leaves the memory size, which firmware reads.
fn memory_register(index: u8, bytes: u64) -> u8 {
    let kib = |from: u64| (bytes.saturating_sub(from) >> 10).min(0xFFFF);
    let above_16m = (bytes.saturating_sub(16 << 20) >> 16).min(0xFFFF);
    let (value, high) = match index {
        0x15 | 0x16 => (640, index == 0x16),
        0x17 | 0x18 => (kib(1 << 20), index == 0x18),
        0x30 | 0x31 => (kib(1 << 20), index == 0x31),
        0x34 | 0x35 => (above_16m, index == 0x35),
        _ => (0, false),
    };
    (value >> if high { 8 } else { 0 }) as u8
}

impl Machine {
    /// The CMOS register `index` of a machine with `memory` bytes of RAM.
    pub(super) fn cmos(index: u8, memory: usize) -> u8 {
        let time = crate::clock::unix_time() as i64;
        let (year, month, day) = date(time.div_euclid(86400));
        let second = time.rem_euclid(86400);
        match index {
            0x00 => bcd(second % 60),
            0x02 => bcd(second / 60 % 60),
            0x04 => bcd(second / 3600),
            0x07 => bcd(day),
            0x08 => bcd(month),
            0x09 => bcd(year % 100),
            0x32 => bcd(year / 100),
            0x0A => 0x26, // no update in progress
            0x0B => 0x02, // 24 hours, BCD
            0x0D => 0x80, // the battery is good
            index => memory_register(index, memory as u64),
        }
    }
}
