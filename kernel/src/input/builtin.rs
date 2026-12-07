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

/// Ctrl+C while a script runs (and no program took it): the script stops at its next step.
fn stop_script(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.typed() == Some('\x03') && crate::script::running() => {
            crate::script::request_interrupt();
            Action::Consume
        }
        _ => Action::Pass,
    }
}

/// Alt+Shift or Super+Space: the next keyboard layout. Only PS/2 reports the modifier keys alone. The
/// modifier events themselves are passed on (a consumed release would leave Shift or Alt pressed); only the
/// space of Super+Space is swallowed.
fn layout_switch(event: &Event) -> Action {
    static SWITCHER: crate::sync::Lock<crate::keymap::Switcher> =
        crate::sync::Lock::new(crate::keymap::Switcher::new());
    let Event::Key(key) = event else { return Action::Pass };
    if key.source != super::Source::Ps2 {
        return Action::Pass;
    }
    let (extended, code) = (key.code >= 0x100, (key.code & 0xFF) as u8);
    let switch = SWITCHER.lock().feed(extended, code, key.pressed, crate::keymap::shortcut());
    if switch {
        crate::keymap::next();
    }
    if switch && code == 0x39 { Action::Consume } else { Action::Pass }
}

pub(super) fn register_all() {
    register(interrupt);
    register(stop_script);
    register(layout_switch);
    register(emergency);
}
