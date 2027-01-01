//! Targets: who receives keys. Every target has its own bounded queue; keys go to the focused one,
//! pointer events to the desktop.

use super::event::Event;
use super::queue::Queue;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// A consumer of events: the text console, the desktop, or a program in a terminal window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target(u32);

impl Target {
    /// Text console 1: its shell and the program it runs in the foreground. The serial port types here.
    pub const CONSOLE: Target = Target(0);
    pub const DESKTOP: Target = Target(1);
    /// Text consoles 2 to 6 are `CONSOLE_BASE + 1` to `+ 5`, far from the job numbers.
    const CONSOLE_BASE: u32 = 0x8000_0000;

    /// The program with this job number, running in a terminal window.
    pub fn job(id: u32) -> Target {
        Target(id.saturating_add(2).min(Self::CONSOLE_BASE - 1))
    }

    /// Text console `vt` (0 is console 1).
    pub fn console(vt: u8) -> Target {
        if vt == 0 { Target::CONSOLE } else { Target(Self::CONSOLE_BASE + vt as u32) }
    }

    /// The number of the text console this target is (0 is console 1), if it is one.
    pub fn console_number(self) -> Option<u8> {
        match self.0 {
            0 => Some(0),
            n if n > Self::CONSOLE_BASE => u8::try_from(n - Self::CONSOLE_BASE).ok(),
            _ => None,
        }
    }

    fn is_job(self) -> bool {
        self.0 >= 2 && self.0 < Self::CONSOLE_BASE
    }

    pub fn name(self) -> alloc::string::String {
        match (self.0, self.console_number()) {
            (0, _) => "console".into(),
            (_, Some(vt)) if (vt as usize) < crate::console::CONSOLES => alloc::format!("console {}", vt + 1),
            (_, Some(vt)) if crate::console::is_terminal(vt) => alloc::format!("terminal window (screen {vt})"),
            (_, Some(vt)) => alloc::format!("mux pane {}", vt as usize - crate::console::CONSOLES + 1),
            (1, _) => "desktop".into(),
            (n, _) => alloc::format!("program {}", n - 2),
        }
    }
}

/// Targets with a queue at the same time; more would only be a way to use up memory.
const MAX_TARGETS: usize = 36;

static QUEUES: Lock<Vec<(Target, Queue)>> = Lock::new(Vec::new());
static FOCUS: AtomicU32 = AtomicU32::new(0);
/// The targets whose program reads the pointer itself (an event device, console mouse input, a DOS program).
static POINTER: Lock<Vec<Target>> = Lock::new(Vec::new());

/// Does the program of `target` want pointer reports while it has the focus?
pub fn wants_pointer(target: Target) -> bool {
    POINTER.lock().contains(&target)
}

/// The program of `target` reads the pointer itself while it has the focus (`on`), or no longer.
pub fn want_pointer(target: Target, on: bool) {
    let mut wanting = POINTER.lock();
    wanting.retain(|t| *t != target);
    if on && wanting.len() < MAX_TARGETS {
        wanting.push(target);
    }
}

/// Where the serial port types while a text console has the focus: console 1, or the focused pane of its mux.
static SERIAL: AtomicU32 = AtomicU32::new(0);

pub fn route_serial(target: Target) {
    SERIAL.store(target.0, Ordering::Release);
}

pub(super) fn serial() -> Target {
    Target(SERIAL.load(Ordering::Acquire))
}

pub fn focus() -> Target {
    Target(FOCUS.load(Ordering::Acquire))
}

pub fn set_focus(target: Target) {
    FOCUS.store(target.0, Ordering::Release);
}

/// Makes a queue for a program's target. Only `open` makes these, so that keys typed for a program that has just
/// ended (the focus still points at it for a moment) cannot bring its queue back and leave it behind.
pub fn open(target: Target) {
    let mut queues = QUEUES.lock();
    if queues.len() < MAX_TARGETS && !queues.iter().any(|(t, _)| *t == target) {
        queues.push((target, Queue::new()));
    }
}

/// Puts an event in the queue of `target` (the console and the desktop get theirs when the first event comes).
/// Returns true if an event was lost for it.
pub(super) fn deliver(target: Target, event: Event) -> bool {
    let mut queues = QUEUES.lock();
    let at = match queues.iter().position(|(t, _)| *t == target) {
        Some(at) => at,
        None if !target.is_job() && queues.len() < MAX_TARGETS => {
            queues.push((target, Queue::new()));
            queues.len() - 1
        }
        None => return true,
    };
    queues[at].1.push(event)
}

/// How many more keys the queue of `target` takes; `None`: a program that has none.
pub fn room(target: Target) -> Option<usize> {
    let waiting = QUEUES.lock().iter().find(|(t, _)| *t == target).map(|(_, q)| q.len());
    waiting.or((!target.is_job()).then_some(0)).map(|waiting| super::queue::CAPACITY.saturating_sub(waiting))
}

/// An interrupt reached `target`: the keys that wait for it are thrown away.
pub fn drop_typed(target: Target) {
    if let Some((_, queue)) = QUEUES.lock().iter_mut().find(|(t, _)| *t == target) {
        queue.flush();
    }
}

/// How often `drop_typed` has emptied the queue of `target`.
pub fn flushes(target: Target) -> u64 {
    QUEUES.lock().iter().find(|(t, _)| *t == target).map_or(0, |(_, q)| q.flushed())
}

pub(super) fn pop(target: Target) -> Option<Event> {
    QUEUES.lock().iter_mut().find(|(t, _)| *t == target).and_then(|(_, q)| q.pop())
}

/// Forgets a target and what was still queued for it (a program that ended).
pub fn close(target: Target) {
    QUEUES.lock().retain(|(t, _)| *t != target);
}

/// Target, events waiting and events dropped, for every queue.
pub fn queues() -> Vec<(Target, usize, u64)> {
    QUEUES.lock().iter().map(|(t, q)| (*t, q.len(), q.dropped())).collect()
}
