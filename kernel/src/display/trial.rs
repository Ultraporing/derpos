//! A size of the display device on trial: Settings > Display shows it at once, and unless it is kept within
//! `screen::TRIAL_SECONDS` it goes back to the size before, so that a size the monitor cannot show does no harm.

use crate::{console, cpu, screen};
use core::sync::atomic::{AtomicU64, Ordering};

/// The size before the trial: width in the high half, height in the low half.
static BEFORE: AtomicU64 = AtomicU64::new(0);
/// The tick the trial ends at; 0: no trial.
static DEADLINE: AtomicU64 = AtomicU64::new(0);

fn now_size() -> Option<(u32, u32)> {
    console::framebuffer().map(|f| (f.1 as u32, f.2 as u32))
}

/// Shows the size now, on trial. A second trial before the first ended goes back to the size before the first.
pub fn try_mode(width: u32, height: u32) -> Result<(), &'static str> {
    let before = match seconds_left() {
        Some(_) => BEFORE.load(Ordering::Relaxed),
        None => now_size().map_or(0, |(w, h)| (w as u64) << 32 | h as u64),
    };
    super::set_mode(width, height)?;
    BEFORE.store(before, Ordering::Relaxed);
    DEADLINE.store(cpu::ticks() + screen::TRIAL_SECONDS * cpu::TIMER_HZ, Ordering::Relaxed);
    Ok(())
}

/// Of a running trial.
pub fn seconds_left() -> Option<u64> {
    let end = DEADLINE.load(Ordering::Relaxed);
    (end != 0).then(|| end.saturating_sub(cpu::ticks()).div_ceil(cpu::TIMER_HZ))
}

/// The size on trial stays.
pub fn keep() {
    DEADLINE.store(0, Ordering::Relaxed);
}

/// Back to the size before the trial (if one runs).
pub fn revert() {
    if DEADLINE.swap(0, Ordering::Relaxed) == 0 {
        return;
    }
    let before = BEFORE.load(Ordering::Relaxed);
    let (width, height) = ((before >> 32) as u32, before as u32);
    match super::set_mode(width, height) {
        Ok(()) => crate::println!("display: back to {width}x{height}"),
        Err(e) => crate::println!("display: could not go back to {width}x{height}: {e}"),
    }
}

/// Ends a trial whose time is up.
pub fn expire() {
    if seconds_left() == Some(0) {
        revert();
    }
}
