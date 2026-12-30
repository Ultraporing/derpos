//! Keys of program windows beyond typing: modifiers go down, and every key that went down comes up again, which a
//! game needs to know how long a key is held. Typing itself (`WM_KEYDOWN`, `WM_CHAR`) is `native::key_input`.

use super::native::{self, WM_KEYDOWN, WM_KEYUP, WM_RAW_KEY, WM_SYSCHAR, WM_SYSKEYDOWN};
use super::text;
use crate::input::{KeyEvent, Mods, Source};
use crate::sync::Lock;
use alloc::vec::Vec;

/// A key held down in a program window: the window, the physical key, the virtual key code sent, or for a window
/// with `raw_keys` the set 1 code.
struct Held {
    window: u32,
    key: (Source, u16),
    vk: u32,
    raw: u16,
    /// `EXTENDED` or 0, repeated at the release.
    extended: u64,
}
static HELD: Lock<Vec<Held>> = Lock::new(Vec::new());

/// The lParam bit of a key with the E0 prefix: here the right Ctrl and Alt.
pub const EXTENDED: u64 = 1 << 24;

/// The virtual key code of a character as the keyboard layout made it; 0 for none.
pub fn vk(c: char) -> u32 {
    match c {
        '\r' | '\n' => 0x0D,
        '\x08' => 0x08,
        '\t' => 0x09,
        '\x1b' => 0x1B,
        ' ' => 0x20,
        ',' => 0xBC,
        '.' => 0xBE,
        '-' => 0xBD,
        '+' | '=' => 0xBB,
        text::UP => 0x26,
        text::DOWN => 0x28,
        text::LEFT => 0x25,
        text::RIGHT => 0x27,
        text::DELETE => 0x2E,
        text::INSERT => 0x2D,
        text::PAGE_UP => 0x21,
        text::PAGE_DOWN => 0x22,
        text::HOME => 0x24,
        text::END => 0x23,
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u32,
        _ => 0,
    }
}

/// Is the key with this virtual key code held down in a program window now?
pub fn is_held(code: u32) -> bool {
    HELD.lock().iter().any(|h| h.vk == code)
}

/// Shift, Ctrl and Alt by their place on the keyboard.
fn modifier(source: Source, code: u16) -> u32 {
    match (source, code) {
        (Source::Ps2, 0x2A | 0x36) | (Source::Usb, 0xE1 | 0xE5) => 0x10,
        (Source::Ps2, 0x1D | 0x11D) | (Source::Usb, 0xE0 | 0xE4) => 0x11,
        (Source::Ps2, 0x38 | 0x138) | (Source::Usb, 0xE2 | 0xE6) => 0x12,
        _ => 0,
    }
}

/// The virtual key code of F1 to F12 by their set 1 code, which type no character; 0 for other keys.
fn function(set1: u16) -> u32 {
    match set1 {
        0x3B..=0x44 => 0x70 + u32::from(set1 - 0x3B),
        0x57 | 0x58 => 0x7A + u32::from(set1 - 0x57),
        _ => 0,
    }
}

fn release(h: &Held) {
    if h.raw != 0 {
        native::post(h.window, WM_RAW_KEY, h.raw.into(), 0);
    } else {
        native::post(h.window, WM_KEYUP, h.vk.into(), 0xC000_0001 | h.extended);
    }
}

/// The keys go to program window `id` now (`None`: to no program): what is held in other windows comes up there, so
/// that no key stays stuck. Keys typed elsewhere (a password) are never tracked, so none of them reaches a program.
pub fn focus(id: Option<u32>) {
    HELD.lock().retain(|h| {
        let stays = Some(h.window) == id;
        if !stays {
            release(h);
        }
        stays
    });
}

/// Is this Ctrl and a letter? It types a control code, which for H, I, J and M is also that of Backspace, Tab or
/// Enter: the physical key tells them apart.
pub fn ctrl_letter(key: &KeyEvent) -> bool {
    let own_key = matches!(crate::input::codes::set1(key), 0x01 | 0x0E | 0x0F | 0x1C | 0x11C);
    key.source != Source::Serial && key.mods.has(Mods::CTRL) && matches!(key.key, '\x01'..='\x1a') && !own_key
}

/// A key event while program window `id` has the keyboard.
pub fn track(id: u32, key: &KeyEvent) {
    if key.source == Source::Serial {
        return; // a serial line has no releases
    }
    let mut held = HELD.lock();
    let at = held.iter().position(|h| h.key == (key.source, key.code));
    if !key.pressed {
        if let Some(at) = at {
            release(&held.remove(at));
        }
        return;
    }
    if at.is_some() || held.len() >= 16 {
        return;
    }
    let physical = (key.source, key.code);
    if native::peek(id, |w| w.raw_keys) == Some(true) {
        // a virtual machine repeats held keys itself
        let raw = crate::input::codes::set1(key);
        if raw != 0 && !key.repeat {
            held.push(Held { window: id, key: physical, vk: 0, raw, extended: 0 });
            native::post(id, WM_RAW_KEY, raw.into(), 1);
        }
        return;
    }
    // with Ctrl held, letters arrive as control codes
    let control = if ctrl_letter(key) { 0x40 + key.key as u32 } else { 0 };
    let alone = modifier(key.source, key.code).max(control).max(function(crate::input::codes::set1(key)));
    let code = if alone != 0 { alone } else { vk(key.key) };
    if code == 0 {
        return;
    }
    let right = matches!(physical, (Source::Ps2, 0x11D | 0x138) | (Source::Usb, 0xE4 | 0xE6));
    let extended = if right { EXTENDED } else { 0 };
    held.push(Held { window: id, key: physical, vk: code, raw: 0, extended });
    if alone != 0 {
        native::post(id, WM_KEYDOWN, alone as u64, 1 | extended);
    }
}

/// A letter typed with Alt held, which no menu took: `WM_SYSKEYDOWN` and `WM_SYSCHAR`, as dialogs and programs expect
/// their mnemonics.
pub fn sys_key_input(id: u32, c: char) {
    const CONTEXT: u64 = 1 << 29; // Alt is down
    native::post(id, WM_SYSKEYDOWN, vk(c).into(), CONTEXT | 1);
    native::post(id, WM_SYSCHAR, c as u64, CONTEXT | 1);
}
