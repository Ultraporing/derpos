//! The keys of the mux: Ctrl+B and the key after it are taken by an input hook before they reach the focused pane
//! and handed to the console's mux thread through a small queue. The hook only reads atomics and pushes.

use crate::console::{self, CONSOLES};
use crate::input::{Event, Target, hook::Action, key_target};
use crate::sync::Lock;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// What the mux thread of a console is asked to do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// The key typed after Ctrl+B.
    Key(char),
    /// The shell of a pane has ended (`exit`, or the pane was closed).
    Exited(u8),
}

const QUEUE_LIMIT: usize = 32;
static QUEUE: Lock<VecDeque<(u8, Cmd)>> = Lock::new(VecDeque::new());
/// A bit for every console with commands waiting, for the sleeping mux thread (read without the lock).
static PENDING: AtomicU8 = AtomicU8::new(0);
/// A bit for every console whose mux is attached (on its screen and taking keys).
static ATTACHED: AtomicU8 = AtomicU8::new(0);
/// The focused pane of every console's mux (u8::MAX: none).
static FOCUSED: [AtomicU8; CONSOLES] = [const { AtomicU8::new(u8::MAX) }; CONSOLES];
/// Ctrl+B was typed: the next key is a mux command.
static PREFIX: AtomicBool = AtomicBool::new(false);
/// The prefix as it is typed (Ctrl+B).
pub const PREFIX_KEY: char = '\x02';

/// What the mux threads sleep on.
pub fn wake_key() -> usize {
    &QUEUE as *const _ as usize
}

pub fn push(host: u8, cmd: Cmd) {
    {
        let mut queue = QUEUE.lock();
        if queue.len() >= QUEUE_LIMIT && matches!(cmd, Cmd::Key(_)) {
            return; // keys are dropped first; an ended pane is always told
        }
        queue.push_back((host, cmd));
    }
    PENDING.fetch_or(1 << host, Ordering::Release);
    crate::task::wake(wake_key());
}

/// The next command for console `host`'s mux.
pub fn take(host: u8) -> Option<Cmd> {
    let mut queue = QUEUE.lock();
    let at = queue.iter().position(|(h, _)| *h == host);
    let cmd = at.and_then(|at| queue.remove(at)).map(|(_, cmd)| cmd);
    if !queue.iter().any(|(h, _)| *h == host) {
        PENDING.fetch_and(!(1 << host), Ordering::Release);
    }
    cmd
}

pub fn pending(host: u8) -> bool {
    PENDING.load(Ordering::Acquire) & (1 << host) != 0
}

pub fn attached(host: u8) -> bool {
    (host as usize) < CONSOLES && ATTACHED.load(Ordering::Acquire) & (1 << host) != 0
}

pub fn set_attached(host: u8, on: bool) {
    if on {
        ATTACHED.fetch_or(1 << host, Ordering::AcqRel);
    } else {
        ATTACHED.fetch_and(!(1 << host), Ordering::AcqRel);
    }
}

pub fn set_focused(host: u8, pane: Option<u8>) {
    if let Some(slot) = FOCUSED.get(host as usize) {
        slot.store(pane.unwrap_or(u8::MAX), Ordering::Release);
    }
}

/// Where the keys of console `vt` go: to the focused pane while its mux is attached, else to the console.
pub fn target_of(vt: u8) -> Target {
    match FOCUSED.get(vt as usize).map(|f| f.load(Ordering::Acquire)) {
        Some(pane) if pane != u8::MAX && attached(vt) => Target::console(pane),
        _ => Target::console(vt),
    }
}

/// The input hook: Ctrl+B typed on a pane of an attached mux starts a command, the next typed key is the command.
pub fn hook(event: &Event) -> Action {
    let Event::Key(key) = event else { return Action::Pass };
    let Some(typed) = key.typed() else { return Action::Pass };
    let Some(pane) = key_target(key).console_number() else { return Action::Pass };
    let host = console::home(pane);
    if (pane as usize) < CONSOLES || !attached(host) {
        return Action::Pass;
    }
    if PREFIX.swap(false, Ordering::AcqRel) {
        push(host, Cmd::Key(typed));
        return Action::Consume;
    }
    if typed == PREFIX_KEY {
        PREFIX.store(true, Ordering::Release);
        return Action::Consume;
    }
    Action::Pass
}
