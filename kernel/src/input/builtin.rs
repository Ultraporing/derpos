//! The kernel's own hooks.

use super::hook::{Action, register};
use super::{Event, Mods, focus};

/// Ctrl+C interrupts the program of the focused target, if it has not turned that off (raw mode
/// without ISIG). Without such a program the key goes on to the shell's line editor.
fn interrupt(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.typed() == Some('\x03') && crate::process::interrupt(focus()) => Action::Consume,
        _ => Action::Pass,
    }
}

/// Ctrl+Alt+Del ends the program of the focused target for good: it cannot ignore or handle this. The physical
/// key is compared (Delete is 0xE0 0x53 on PS/2, usage 0x4C on USB), so it works on every layout.
fn emergency(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.chord(Mods::CTRL | Mods::ALT, 0x153, 0x4C) && crate::process::kill(focus()) => {
            Action::Consume
        }
        _ => Action::Pass,
    }
}

pub(super) fn register_all() {
    register(interrupt);
    register(emergency);
}
