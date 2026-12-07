//! The one place where a running script learns that the user wants it to stop (Ctrl+C). The hook in
//! `input/builtin.rs` calls `request_interrupt()` while a script runs; the script engine asks `interrupted()` before
//! every step and while it sleeps, and that also reads the input devices now and then (nothing else does while a
//! script loops).

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static REQUESTED: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicU32 = AtomicU32::new(0);

/// Asks the running script to stop at the next step.
pub fn request_interrupt() {
    REQUESTED.store(true, Ordering::Relaxed);
}

/// Has a stop been requested? Every 64th call it reads the input devices first, so that Ctrl+C is seen.
pub fn interrupted() -> bool {
    if CALLS.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
        crate::input::poll();
    }
    REQUESTED.load(Ordering::Relaxed)
}

/// Forgets a request (a new script run starts clean).
pub(super) fn clear() {
    REQUESTED.store(false, Ordering::Relaxed);
}
