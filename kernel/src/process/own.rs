//! The lock of what a program's thread and the kernel both use (`Own`).

use super::Own;
use crate::task;
use core::sync::atomic::Ordering;

impl Own {
    pub(super) fn try_lock(&self) -> bool {
        self.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok()
    }

    pub(super) fn lock(&self) {
        while !self.try_lock() {
            task::yield_now();
        }
    }

    pub(super) fn unlock(&self) {
        self.busy.store(false, Ordering::Release);
    }
}
