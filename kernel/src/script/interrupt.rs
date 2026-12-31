//! The one place where a running script learns that the user wants it to stop (Ctrl+C). The hook in
//! `input/builtin.rs` calls `request_interrupt_on()` while a script runs on the console the key was typed on; the
//! script engine asks `interrupted()` before every step and while it sleeps, and that also reads the input devices
//! now and then (nothing else does while a script loops). Every console has its own request.

use crate::console::SLOTS;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static REQUESTED: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
static CALLS: AtomicU32 = AtomicU32::new(0);
/// A command that is not a script but can be stopped runs on this console (`watch`).
static WATCHED: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

/// While it lives, Ctrl+C on the caller's console is a request that `interrupted` reports.
pub struct Watch(usize);

pub fn watch() -> Watch {
    clear();
    let vt = super::vt();
    WATCHED[vt].store(true, Ordering::Relaxed);
    Watch(vt)
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCHED[self.0].store(false, Ordering::Relaxed);
        REQUESTED[self.0].store(false, Ordering::Relaxed);
    }
}

pub fn watched(vt: u8) -> bool {
    WATCHED.get(vt as usize).is_some_and(|w| w.load(Ordering::Relaxed))
}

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
pub fn clear() {
    REQUESTED[super::vt()].store(false, Ordering::Relaxed);
}
