//! Waitable timers. A timer is signalled when its time has come; the threads that wait for it look at the clock, so
//! the kernel keeps no list of running timers. Completion routines are not supported.

use super::sync::{COUNT, STATE, TIMER_AUTO, TIMER_MANUAL};
use super::*;
use core::sync::atomic::AtomicU64;

/// Where the block keeps the tick at which the timer fires (0: not set). The same place as a thread's function.
const DUE: u64 = sync::FUNCTION;
const FILETIME_UNIX: u64 = 116_444_736_000_000_000;

impl Process {
    /// The tick at which the timer behind `handle` fires next, 0 if it is not set.
    pub(super) fn timer_due(&self, handle: u64) -> u64 {
        due_word(handle).load(Ordering::Acquire)
    }

    /// Signals the timer if its time has come, and sets the next time of a periodic one.
    pub(super) fn timer_check(&mut self, handle: u64) {
        let (word, now) = (due_word(handle), cpu::ticks());
        let due = word.load(Ordering::Acquire);
        if due == 0 || now < due {
            return;
        }
        let period = self.word(handle, COUNT).load(Ordering::Relaxed) as u64;
        let next = if period == 0 { 0 } else { due + ((now - due) / period + 1) * period };
        if word.compare_exchange(due, next, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            self.word(handle, STATE).store(1, Ordering::Release);
        }
    }

    /// `SetWaitableTimer`: `due` in units of 100 ns, negative from now on, else a point in time (`FILETIME`).
    fn set_timer(&mut self, handle: u64, due: i64, period_ms: u64) {
        let at = due_ticks(due);
        self.word(handle, STATE).store(0, Ordering::Release);
        self.word(handle, COUNT).store(period_ticks(period_ms) as u32, Ordering::Relaxed);
        due_word(handle).store(at, Ordering::Release);
        self.futex_wake(handle, u64::MAX);
    }
}

/// The tick at which a time given as in `SetWaitableTimer` comes (never 0, which means "not set").
pub(super) fn due_ticks(due: i64) -> u64 {
    let units_per_tick = 10_000_000 / cpu::TIMER_HZ;
    let wait = match u64::try_from(due) {
        Err(_) => due.unsigned_abs(),
        Ok(at) => at.saturating_sub(crate::clock::unix_time() * 10_000_000 + FILETIME_UNIX),
    };
    cpu::ticks().saturating_add(wait.div_ceil(units_per_tick)).max(1)
}

/// A period in milliseconds as ticks (rounded up).
pub(super) fn period_ticks(period_ms: u64) -> u64 {
    (period_ms.min(1 << 30) * cpu::TIMER_HZ).div_ceil(1000)
}

/// Callers have checked that `handle` is a timer.
fn due_word(handle: u64) -> &'static AtomicU64 {
    unsafe { &*((handle + DUE) as *const AtomicU64) }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let kind = |manual: bool| if manual { TIMER_MANUAL } else { TIMER_AUTO };
    match name {
        // CreateWaitableTimer(attributes, manual, name)
        "CreateWaitableTimerA" | "CreateWaitableTimerW" => {
            Done::Return(p.create_named(a[2], wide, kind(a[1] as u32 != 0), 0, 0))
        }
        // CreateWaitableTimerEx(attributes, name, flags, access); the high resolution flag changes nothing
        "CreateWaitableTimerExA" | "CreateWaitableTimerExW" => {
            Done::Return(p.create_named(a[1], wide, kind(a[2] & 1 != 0), 0, 0))
        }
        // SetWaitableTimer(handle, &due, period, routine, argument, resume); SetWaitableTimerEx alike
        "SetWaitableTimer" | "SetWaitableTimerEx" | "CancelWaitableTimer" => {
            if !matches!(p.object_kind(a[0]), Some(TIMER_MANUAL | TIMER_AUTO)) {
                p.win_error = 6;
                return Done::Return(0);
            }
            if name == "CancelWaitableTimer" {
                due_word(a[0]).store(0, Ordering::Release);
                return Done::Return(1);
            }
            let period = a[2] as i32;
            if period < 0 || !p.accessible(a[1], 8, false) {
                p.win_error = 87;
                return Done::Return(0);
            }
            if a[3] != 0 {
                p.win_error = 50;
                return Done::Return(0);
            }
            let due = p.peek64(a[1]) as i64;
            p.set_timer(a[0], due, period as u64);
            p.win_error = 0;
            Done::Return(1)
        }
        _ => Done::Next,
    }
}
