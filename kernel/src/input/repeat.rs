//! Key repeat (typematic): how long a held key waits before it repeats, and how often it repeats then. One pair of
//! values for every keyboard (settings `Keyboard.RepeatDelay` and `Keyboard.RepeatRate`): a PS/2 keyboard repeats
//! in its own hardware and is told the values with its command 0xF3; a USB keyboard sends nothing while a key stays
//! down, so its driver repeats by itself with them (`usb/keyboard.rs`).
//!
//! The values are atomics: the USB driver reads them at every look without a lock.

use core::sync::atomic::{AtomicU32, Ordering};

/// The delays a PS/2 keyboard knows (in milliseconds); other values are rounded to the nearest of them.
pub const DELAYS: [u32; 4] = [250, 500, 750, 1000];
/// Repeats per second: 2 to 30, what a PS/2 keyboard can do.
pub const RATES: core::ops::RangeInclusive<u32> = 2..=30;
pub const DEFAULT_DELAY: u32 = 500;
pub const DEFAULT_RATE: u32 = 30;

static DELAY_MS: AtomicU32 = AtomicU32::new(DEFAULT_DELAY);
static RATE: AtomicU32 = AtomicU32::new(DEFAULT_RATE);
/// The typematic byte last sent to the PS/2 keyboard (0x100: none yet).
static SENT: AtomicU32 = AtomicU32::new(0x100);

/// A delay rounded to one the hardware knows.
pub fn round_delay(ms: u32) -> u32 {
    DELAYS.into_iter().min_by_key(|d| d.abs_diff(ms)).unwrap_or(DEFAULT_DELAY)
}

pub fn delay_ms() -> u32 {
    DELAY_MS.load(Ordering::Relaxed)
}

pub fn rate() -> u32 {
    RATE.load(Ordering::Relaxed)
}

/// Takes new values (rounded and clamped) and tells the PS/2 keyboard if they changed.
pub fn set(delay_ms: u32, rate: u32) {
    let (delay, rate) = (round_delay(delay_ms), rate.clamp(*RATES.start(), *RATES.end()));
    DELAY_MS.store(delay, Ordering::Relaxed);
    RATE.store(rate, Ordering::Relaxed);
    apply_ps2();
}

/// Tells the PS/2 keyboard the current values, unless it already has them. Nothing without a PS/2 controller.
pub fn apply_ps2() {
    let byte = ps2_byte(delay_ms(), rate());
    if SENT.swap(byte as u32, Ordering::Relaxed) != byte as u32 {
        super::exclusive(|| crate::keyboard::typematic(byte));
    }
}

/// The parameter of the PS/2 command 0xF3: bits 5-6 the delay in 250 ms steps from 250, bits 0-4 the period
/// (8 + bits 0-2) * 2^(bits 3-4) * 4.17 ms; the one with the repeat rate closest to `rate`.
pub fn ps2_byte(delay_ms: u32, rate: u32) -> u8 {
    let delay = DELAYS.iter().position(|&d| d == round_delay(delay_ms)).unwrap_or(1) as u8;
    // repeats per 1000 seconds of each code (its period in 10 us units), against the wanted rate in the same unit
    let per_ks = |code: u32| 100_000_000 / ((8 + (code & 7)) * (1 << (code >> 3 & 3)) * 417);
    let code = (0..32u32).min_by_key(|&c| per_ks(c).abs_diff(rate * 1000)).unwrap_or(0);
    delay << 5 | code as u8
}

/// TSC counts until the first repeat and between two repeats (0 before the TSC is measured).
pub fn tsc_times() -> (u64, u64) {
    let second = crate::cpu::tsc_per_second();
    (second / 1000 * delay_ms() as u64, second / rate().max(1) as u64)
}

/// The rounding of delays and the PS/2 codes of the extreme rates.
pub fn selftest() -> bool {
    round_delay(0) == 250
        && round_delay(620) == 500
        && round_delay(5000) == 1000
        && ps2_byte(250, 30) == 0x00
        && ps2_byte(1000, 2) == 0x7F
        && ps2_byte(500, 10) & 0x60 == 0x20
        && ps2_byte(500, 10) & 0x1F == 0x0C
}
