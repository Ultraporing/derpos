//! The one place where a running script learns that the user wants it to stop (Ctrl+C). The hook in
//! `input/builtin.rs` calls `request_interrupt_on()` while a script runs on the console the key was typed on; the
//! script engine asks `interrupted()` before every step and while it sleeps, and that also reads the input devices
//! now and then (nothing else does while a script loops). Every console has its own request.

use crate::console::CONSOLES;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static REQUESTED: [AtomicBool; CONSOLES] = [const { AtomicBool::new(false) }; CONSOLES];
static CALLS: AtomicU32 = AtomicU32::new(0);

/// Asks the script running on the caller's console to stop at the next step.
pub fn request_interrupt() {
    request_interrupt_on(super::vt() as u8);
}

/// Asks the script running on console `vt` to stop at the next step.
pub fn request_interrupt_on(vt: u8) {
    if let Some(flag) = REQUESTED.get(vt as usize) {
        flag.store(true, Ordering::Relaxed);
    }
}

/// Has a stop been requested? Every 64th call it reads the input devices first, so that Ctrl+C is seen.
pub fn interrupted() -> bool {
    if CALLS.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
        crate::input::poll();
    }
    REQUESTED[super::vt()].load(Ordering::Relaxed)
}

/// Forgets a request (a new script run starts clean).
pub(super) fn clear() {
    REQUESTED[super::vt()].store(false, Ordering::Relaxed);
}
