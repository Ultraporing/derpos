//! The battery backed clock (CMOS RTC, ports 0x70/0x71). All access goes through one lock because the index
//! and data port form a pair; the waits are bounded so a missing clock (reads 0xFF) cannot hang the kernel.

use super::civil::{self, Civil};
use crate::cpu::{inb, outb};
use crate::sync::Lock;

static CMOS: Lock<()> = Lock::new(());

const SECOND: u8 = 0;
const MINUTE: u8 = 2;
const HOUR: u8 = 4;
const DAY: u8 = 7;
const MONTH: u8 = 8;
const YEAR: u8 = 9;
const STATUS_A: u8 = 0x0A;
const STATUS_B: u8 = 0x0B;
const UPDATING: u8 = 0x80;
const HOURS_24: u8 = 2;
const BINARY: u8 = 4;
const SET: u8 = 0x80;
const WAIT_LIMIT: u32 = 200_000;

fn read_register(index: u8) -> u8 {
    // SAFETY (port I/O): 0x70/0x71 are the CMOS index and data ports; the index byte is a register number
    // with NMI left enabled (bit 7 clear), and the caller holds the CMOS lock.
    outb(0x70, index);
    inb(0x71)
}

fn write_register(index: u8, value: u8) {
    outb(0x70, index);
    outb(0x71, value);
}

/// The century register named by the FADT (0 if the firmware does not have one).
fn century_register() -> u8 {
    // registers 0..=0x0D are the time and status; implausible values from broken firmware are ignored
    let register = crate::acpi::info().map_or(0, |acpi| acpi.century);
    if (0x0E..0x80).contains(&register) { register } else { 0 }
}

fn from_bcd(v: u8) -> i64 {
    ((v >> 4) as i64) * 10 + (v & 15) as i64
}

fn to_bcd(v: u32) -> u8 {
    ((v / 10) << 4 | v % 10) as u8
}

/// What the RTC shows, as seconds since 1970 of that wall clock (no zone applied); `None` if it does not work.
pub fn read() -> Option<i64> {
    let _guard = CMOS.lock();
    let century = century_register();
    let snapshot = || {
        let mut waited = 0;
        while read_register(STATUS_A) & UPDATING != 0 {
            waited += 1;
            if waited > WAIT_LIMIT {
                return None;
            }
        }
        let regs = [SECOND, MINUTE, HOUR, DAY, MONTH, YEAR, if century != 0 { century } else { 0x32 }];
        Some(regs.map(read_register))
    };
    let (mut now, mut again) = (snapshot()?, snapshot()?);
    for _ in 0..4 {
        if now == again {
            break;
        }
        (now, again) = (again, snapshot()?);
    }
    let status_b = read_register(STATUS_B);
    if read_register(STATUS_A) == 0xFF && status_b == 0xFF {
        return None; // no clock: the bus floats high
    }
    let value = |v: u8| if status_b & BINARY != 0 { v as i64 } else { from_bcd(v) };
    let [second, minute, hour, day, month, year, century_value] = now;
    let mut hours = value(hour & 0x7F);
    if status_b & HOURS_24 == 0 {
        hours = hours % 12 + if hour & 0x80 != 0 { 12 } else { 0 };
    }
    let century_value = value(century_value);
    let year = if (19..=21).contains(&century_value) { century_value * 100 + value(year) } else { 2000 + value(year) };
    let c = Civil {
        year,
        month: value(month) as u32,
        day: value(day) as u32,
        hour: hours as u32,
        minute: value(minute) as u32,
        second: value(second) as u32,
    };
    if c.year < 2000 {
        return None;
    }
    civil::to_unix(&c)
}

/// Sets the RTC to the wall clock `secs` (seconds since 1970, years 2000..=2099).
pub fn write(secs: i64) -> Result<(), &'static str> {
    let c = civil::from_unix(secs);
    if !(2000..=2099).contains(&c.year) {
        return Err("the hardware clock holds years 2000 to 2099");
    }
    let _guard = CMOS.lock();
    let status_b = read_register(STATUS_B);
    if read_register(STATUS_A) == 0xFF && status_b == 0xFF {
        return Err("no hardware clock");
    }
    let binary = status_b & BINARY != 0;
    let encode = |v: u32| if binary { v as u8 } else { to_bcd(v) };
    let hour = if status_b & HOURS_24 != 0 {
        encode(c.hour)
    } else {
        encode(if c.hour % 12 == 0 { 12 } else { c.hour % 12 }) | if c.hour >= 12 { 0x80 } else { 0 }
    };
    write_register(STATUS_B, status_b | SET); // stop updates while the fields are written
    write_register(SECOND, encode(c.second));
    write_register(MINUTE, encode(c.minute));
    write_register(HOUR, hour);
    write_register(DAY, encode(c.day));
    write_register(MONTH, encode(c.month));
    write_register(YEAR, encode((c.year % 100) as u32));
    let century = century_register();
    if century != 0 {
        write_register(century, encode((c.year / 100) as u32)); // only where the FADT names the register
    }
    write_register(STATUS_B, status_b & !SET);
    Ok(())
}
