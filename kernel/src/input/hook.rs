//! Kernel hooks, like `WH_KEYBOARD_LL` on Windows: a registered function sees every event before it
//! reaches any queue and may consume it. Hooks run in the context of whoever polls the hardware, so
//! they must be short, must not wait for input and must not poll it themselves.

use super::event::Event;
use crate::sync::Lock;
use core::sync::atomic::{AtomicU64, Ordering};

pub type Hook = fn(&Event) -> Action;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Hand the event on to the next hook and then to the queue of the focused target.
    Pass,
    /// The hook dealt with the event: nobody else sees it.
    Consume,
}

const SLOTS: usize = 8;
static HOOKS: Lock<[Option<Hook>; SLOTS]> = Lock::new([None; SLOTS]);
static CONSUMED: AtomicU64 = AtomicU64::new(0);

/// A registered hook; give it to `unregister` to remove it.
#[derive(Clone, Copy)]
pub struct HookId(usize);

/// Adds a hook behind the others. None when all slots are taken.
pub fn register(hook: Hook) -> Option<HookId> {
    let mut hooks = HOOKS.lock();
    let slot = hooks.iter().position(Option::is_none)?;
    hooks[slot] = Some(hook);
    Some(HookId(slot))
}

pub fn unregister(id: HookId) {
    if let Some(slot) = HOOKS.lock().get_mut(id.0) {
        *slot = None;
    }
}

/// Runs the hooks in order; false if one consumed the event.
pub(super) fn run(event: &Event) -> bool {
    let hooks = *HOOKS.lock(); // a copy: a hook may register or remove hooks
    for hook in hooks.into_iter().flatten() {
        if hook(event) == Action::Consume {
            CONSUMED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
    }
    true
}

pub fn count() -> usize {
    HOOKS.lock().iter().flatten().count()
}

pub fn consumed() -> u64 {
    CONSUMED.load(Ordering::Relaxed)
}
