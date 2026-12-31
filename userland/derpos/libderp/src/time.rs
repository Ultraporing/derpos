//! Clocks and sleeping.

use crate::sys::{self, number};

pub fn sleep_ms(milliseconds: u64) {
    let time = [milliseconds / 1000, milliseconds % 1000 * 1_000_000];
    sys::call(number::NANOSLEEP, [time.as_ptr() as u64, 0, 0, 0, 0, 0]);
}

/// Milliseconds since the machine started (10 ms steps).
pub fn uptime_ms() -> u64 {
    let mut time = [0u64; 2];
    sys::call(number::CLOCK_GETTIME, [1, time.as_mut_ptr() as u64, 0, 0, 0, 0]);
    time[0] * 1000 + time[1] / 1_000_000
}
