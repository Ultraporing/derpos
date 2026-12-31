//! `alarm`, `setitimer` and `getitimer` with the real time timer: SIGALRM when it runs out. Nothing runs for it in
//! the background: the time is looked at wherever a thread looks for signals (on the way back to the program, also
//! from the timer interrupt, and while a system call waits).

use super::*;

const SIGALRM: u64 = 14;
/// The longest a timer is set for, in seconds (about 31 years), so that no sum of ticks overflows.
const LONGEST: u64 = 1_000_000_000;
const MICROS_PER_TICK: u64 = 1_000_000 / cpu::TIMER_HZ;

/// Ticks of a `struct timeval`, rounded up; None if it is not one.
fn ticks(seconds: i64, micros: i64) -> Option<u64> {
    if seconds < 0 || !(0..1_000_000).contains(&micros) {
        return None;
    }
    Some((seconds as u64).min(LONGEST) * cpu::TIMER_HZ + (micros as u64).div_ceil(MICROS_PER_TICK))
}

impl Process {
    /// Sends SIGALRM if the timer has run out. Cheap while none is set.
    pub(super) fn ring(&self) {
        let deadline = self.own.alarm.load(Ordering::Acquire);
        let now = cpu::ticks();
        if deadline == 0 || now < deadline {
            return;
        }
        let interval = self.own.alarm_interval.load(Ordering::Acquire);
        let next = if interval == 0 { 0 } else { now + interval - (now - deadline) % interval };
        // one of the threads that see it sends the signal
        if self.own.alarm.compare_exchange(deadline, next, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            self.own.pending.fetch_or(1 << (SIGALRM - 1), Ordering::AcqRel);
        }
    }

    /// Sets the timer to (ticks until it rings, ticks between the rings after that); what it was before.
    fn set_alarm(&mut self, new: Option<(u64, u64)>) -> (u64, u64) {
        self.ring();
        let now = cpu::ticks();
        let deadline = self.own.alarm.load(Ordering::Acquire);
        // without the extra tick below; a timer under way has at least one left
        let left = if deadline == 0 { 0 } else { deadline.saturating_sub(now + 1).max(1) };
        let before = (left, self.own.alarm_interval.load(Ordering::Acquire));
        if let Some((value, interval)) = new {
            self.own.alarm_interval.store(interval, Ordering::Release);
            // the tick under way does not count
            self.own.alarm.store(if value == 0 { 0 } else { now + value + 1 }, Ordering::Release);
        }
        before
    }

    /// alarm: the seconds that were left of the one before.
    pub(super) fn alarm(&mut self, seconds: u64) -> i64 {
        let value = (seconds as u32 as u64).min(LONGEST) * cpu::TIMER_HZ;
        let (left, _) = self.set_alarm(Some((value, 0)));
        left.div_ceil(cpu::TIMER_HZ) as i64
    }

    /// setitimer (`new` given) and getitimer. Only ITIMER_REAL is there. `wide`: 64 bit fields, else 32 bit.
    pub(super) fn itimer(&mut self, which: u64, new: Option<u64>, old: u64, wide: bool) -> i64 {
        if which != 0 {
            return EINVAL;
        }
        let size = if wide { 32 } else { 16 };
        let new = match new {
            // a null pointer stops the timer, as on Linux
            Some(0) => Some((0, 0)),
            Some(at) => {
                if !self.accessible(at, size, false) {
                    return EFAULT;
                }
                let raw = usercopy::vec::<u8>(at, size as usize);
                let word = |i: usize| match wide {
                    true => i64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap()),
                    false => i32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) as i64,
                };
                // it_interval, then it_value
                let (Some(interval), Some(value)) = (ticks(word(0), word(1)), ticks(word(2), word(3))) else {
                    return EINVAL;
                };
                Some((value, interval))
            }
            None => None,
        };
        if old != 0 && !self.accessible(old, size, true) {
            return EFAULT;
        }
        let (left, interval) = self.set_alarm(new);
        if old == 0 {
            return 0;
        }
        let words = [interval, left].map(|t| [t / cpu::TIMER_HZ, t % cpu::TIMER_HZ * MICROS_PER_TICK]);
        let mut out = Vec::new();
        for word in words.as_flattened() {
            out.extend_from_slice(&word.to_le_bytes()[..if wide { 8 } else { 4 }]);
        }
        self.put(old, &out)
    }
}
