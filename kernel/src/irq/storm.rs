//! The storm rule: per vector, a window of 100,000 interrupts; if at most 100 of them were claimed, the vector is
//! switched off for good. Only atomics, so the interrupt entry of any CPU can count.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const WINDOW: u32 = 100_000;
/// More claimed interrupts than this in a window: no storm.
const CLAIMED_MIN: u32 = 100;

pub struct Window {
    total: AtomicU32,
    claimed: AtomicU32,
    off: AtomicBool,
}

impl Window {
    pub const fn new() -> Window {
        Window { total: AtomicU32::new(0), claimed: AtomicU32::new(0), off: AtomicBool::new(false) }
    }

    /// The vector was switched off.
    pub fn off(&self) -> bool {
        self.off.load(Ordering::Relaxed)
    }

    /// Counts one interrupt. True exactly once: when this one ends a window that was a storm.
    pub fn note(&self, claimed: bool) -> bool {
        if claimed {
            self.claimed.fetch_add(1, Ordering::Relaxed);
        }
        if self.total.fetch_add(1, Ordering::Relaxed) + 1 != WINDOW {
            return false;
        }
        // the window is full: start the next one (counts of other CPUs in between go into it)
        self.total.fetch_sub(WINDOW, Ordering::Relaxed);
        let claimed = self.claimed.swap(0, Ordering::Relaxed);
        claimed <= CLAIMED_MIN && !self.off.swap(true, Ordering::Relaxed)
    }
}

pub fn selftest() -> bool {
    // a device that claims a few: never off
    let busy = Window::new();
    let quiet = (0..3 * WINDOW).all(|i| !busy.note(i % 500 == 0));
    // a storm: off after exactly one window, reported once
    let storm = Window::new();
    let first = (0..WINDOW - 1).all(|_| !storm.note(false)) && !storm.off() && storm.note(false) && storm.off();
    let once = (0..2 * WINDOW).all(|_| !storm.note(false));
    // 100 claimed is still a storm, 101 is not
    let edge = |claimed: u32| {
        let w = Window::new();
        (0..WINDOW).filter(|&i| w.note(i < claimed)).count() == 1
    };
    quiet && first && once && edge(100) && !edge(101)
}
