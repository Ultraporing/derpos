//! `nanosleep`, to the time asked for (the CPU's timer is set for it), and what is left of a timed wait that a
//! signal interrupts without running a handler: the call starts again and waits for the rest only.

use super::*;

impl Process {
    /// The end of the wait that the running thread's interrupted call had, if it starts again.
    pub(super) fn left_over(&self) -> Option<u64> {
        let tid = task::current_tid();
        let mut waits = self.waits.lock();
        let at = waits.iter().position(|w| w.0 == tid)?;
        Some(waits.swap_remove(at).1)
    }

    /// The running thread's call gives up its wait, which would have ended at `until`.
    pub(super) fn keep_wait(&self, until: u64) {
        let tid = task::current_tid();
        let mut waits = self.waits.lock();
        match waits.iter_mut().find(|w| w.0 == tid) {
            Some(wait) => wait.1 = until,
            None => waits.push((tid, until)),
        }
    }

    /// Sleeps for the time of a `timespec`. A signal that wakes ends it early: then the (seconds, nanoseconds) that
    /// were not slept.
    pub(super) fn nap(&mut self, seconds: u64, nanoseconds: u64) -> Result<(), (u64, u64)> {
        // at most an hour at once; what lies beyond is told as not slept when a signal comes
        let asked = seconds.min(3600) * 1_000_000 + nanoseconds.min(999_999_999).div_ceil(1000);
        let until = self.left_over().unwrap_or_else(|| cpu::tsc_after_us(asked));
        let rate = cpu::tsc_per_second().max(1) as u128;
        loop {
            let left = (u128::from(until.saturating_sub(cpu::rdtsc())) * 1_000_000 / rate) as u64;
            if left == 0 {
                return Ok(());
            }
            if self.interrupted() {
                self.keep_wait(until);
                let whole = left / 1_000_000 + seconds.saturating_sub(3600);
                return Err((whole, left % 1_000_000 * 1000));
            }
            task::sleep_us(left.min(10_000));
        }
    }
}
