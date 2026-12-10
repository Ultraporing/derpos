//! Time: the hardware clock (RTC), calendar arithmetic, time zones with daylight saving time, formatting.
//!
//! The kernel's time is seconds since 1970-01-01 UTC. The RTC keeps UTC (like Linux, the default) or the local
//! wall clock (like Windows, `local::set_rtc_local`). The tick counter `cpu::ticks()` is the monotonic source.

pub mod check;
pub mod civil;
pub mod format;
pub mod local;
pub mod rtc;
pub mod sntp;
pub mod sync;
pub mod zones;

pub use civil::civil;

/// Seconds since 1970-01-01 UTC, `None` if the clock does not work.
pub fn now() -> Option<i64> {
    let raw = rtc::read()?;
    if local::rtc_is_local() { Some(local::local_to_utc(zones::get(local::zone_index()), raw)) } else { Some(raw) }
}

/// Seconds since 1970-01-01 UTC, or 0 if the clock looks broken.
pub fn unix_time() -> u64 {
    now().and_then(|t| u64::try_from(t).ok()).unwrap_or(0)
}

/// Sets the hardware clock to the instant `utc`. This is allowed to whoever types at the terminal; a login
/// gate in front of the shell will cover it, as the command goes through the one shell dispatcher.
pub fn set_time(utc: i64) -> Result<(), &'static str> {
    let wall = if local::rtc_is_local() {
        utc.saturating_add(local::offset_at(zones::get(local::zone_index()), utc).seconds)
    } else {
        utc
    };
    if cfg!(feature = "readonly") {
        return Err("this DerpOS build does not set the hardware clock");
    }
    rtc::write(wall)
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
