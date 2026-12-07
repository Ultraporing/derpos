//! The one place where a running script learns that the user wants it to stop (Ctrl+C). The input layer calls
//! `request_interrupt()`; the script engine polls `interrupted()` before every step and while it sleeps.

use core::sync::atomic::{AtomicBool, Ordering};

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Asks the running script to stop at the next step.
pub fn request_interrupt() {
    REQUESTED.store(true, Ordering::Relaxed);
}

/// Has a stop been requested?
pub fn interrupted() -> bool {
    REQUESTED.load(Ordering::Relaxed)
}

/// Forgets a request (a new script run starts clean).
pub(super) fn clear() {
    REQUESTED.store(false, Ordering::Relaxed);
}
