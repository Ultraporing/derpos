//! The kernel's own hooks.

use super::hook::{Action, register};
use super::{Event, focus};

/// Ctrl+C interrupts the program of the focused target, if it has not turned that off (raw mode
/// without ISIG). Without such a program the key goes on to the shell's line editor.
fn interrupt(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.typed() == Some('\x03') && crate::process::interrupt(focus()) => Action::Consume,
        _ => Action::Pass,
    }
}

pub(super) fn register_all() {
    register(interrupt);
}
