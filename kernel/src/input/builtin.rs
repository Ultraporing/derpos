//! The kernel's own hooks.

use super::hook::{Action, register};
use super::{Event, Mods, Source, focus, key_target};

/// Ctrl+C interrupts the program of the target the key goes to, if it has not turned that off (raw mode
/// without ISIG). Without such a program the key goes on to the shell's line editor.
fn interrupt(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.typed() == Some('\x03') && crate::process::interrupt(key_target(key)) => Action::Consume,
        _ => Action::Pass,
    }
}

/// Ctrl+Alt+Del ends the program of the focused target for good: it cannot ignore or handle this. The physical
/// key is compared (Delete is 0xE0 0x53 on PS/2, usage 0x4C on USB), so it works on every layout.
fn emergency(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.chord(Mods::CTRL | Mods::ALT, 0x153, 0x4C) && crate::process::kill(key_target(key)) => {
            Action::Consume
        }
        _ => Action::Pass,
    }
}

/// Ctrl+C while a script runs on the console the key is for (and no program took it): the script stops at its
/// next step. In the desktop that is the console the desktop runs on.
fn stop_script(event: &Event) -> Action {
    let Event::Key(key) = event else { return Action::Pass };
    let vt = key_target(key).console_number().unwrap_or_else(crate::console::shown);
    if key.typed() == Some('\x03') && (crate::script::running_on(vt) || crate::script::watched(vt)) {
        super::drop_typed(key_target(key));
        crate::script::request_interrupt_on(vt);
        return Action::Consume;
    }
    Action::Pass
}

/// In text mode: Alt+F1 to Alt+F6 (also with Ctrl, as on Linux) put that console on the screen, Shift+PgUp and
/// Shift+PgDn scroll back through what went off the top. The desktop keeps these keys for itself.
fn console_keys(event: &Event) -> Action {
    let Event::Key(key) = event else { return Action::Pass };
    if key.source == Source::Serial || focus().console_number().is_none() || !key.pressed {
        return Action::Pass;
    }
    for n in 0..crate::console::CONSOLES as u16 {
        if key.chord(Mods::ALT, 0x3B + n, 0x3A + n) {
            crate::shell::switch_console(n as u8);
            return Action::Consume;
        }
    }
    let page = crate::console::rows().max(2) as isize / 2;
    if key.chord(Mods::SHIFT, 0x149, 0x4B) {
        scroll(page);
        return Action::Consume;
    }
    if key.chord(Mods::SHIFT, 0x151, 0x4E) {
        scroll(-page);
        return Action::Consume;
    }
    Action::Pass
}

/// Scrolls the console on the screen back, or the focused pane while a mux is attached there.
fn scroll(lines: isize) {
    match focus().console_number() {
        Some(pane) if pane as usize >= crate::console::CONSOLES => crate::console::scroll_pane(pane, lines),
        _ => crate::console::scroll(lines),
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
    register(console_keys);
    register(crate::shell::mux_hook);
}
