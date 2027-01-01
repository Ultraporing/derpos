//! The lock of what a program's thread and the kernel both use (`Own`).

use super::{Own, Process};
use crate::task;
use core::sync::atomic::Ordering;

impl Own {
    pub(super) fn try_lock(&self) -> bool {
        let taken = self.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok();
        if taken {
            self.holder.store(task::current_tid(), Ordering::Relaxed);
        }
        taken
    }

    pub(super) fn lock(&self) {
        while !self.try_lock() {
            task::yield_now();
        }
    }

    pub(super) fn unlock(&self) {
        self.holder.store(0, Ordering::Relaxed);
        self.busy.store(false, Ordering::Release);
    }
}

impl Process {
    /// Runs `work` under the process lock: at once if the calling thread has it, else only if it is free (false: it
    /// is not, and `work` did not run). For what a waiting function, which runs without it, does in passing.
    pub(super) fn with_own(&mut self, work: impl FnOnce(&mut Self)) -> bool {
        let own = self.own.clone();
        if own.holder.load(Ordering::Relaxed) == task::current_tid() {
            work(self);
        } else if own.try_lock() {
            work(self);
            own.unlock();
        } else {
            return false;
        }
        true
    }
}
