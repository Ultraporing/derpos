//! Keys of program windows beyond typing: modifiers go down, and every key that went down comes up again, which a
//! game needs to know how long a key is held. Typing itself (`WM_KEYDOWN`, `WM_CHAR`) is `native::key_input`.

use super::native::{self, WM_KEYDOWN, WM_KEYUP, WM_RAW_KEY};
use super::text;
use crate::input::{KeyEvent, Source};
use crate::sync::Lock;
use alloc::vec::Vec;

/// Keys held down in a program window: where they came from, the physical key, the virtual key code sent.
static HELD: Lock<Vec<(Source, u16, u32)>> = Lock::new(Vec::new());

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
        text::HOME => 0x24,
        text::END => 0x23,
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u32,
        _ => 0,
    }
}

/// Is the key with this virtual key code held down in a program window now?
pub fn is_held(code: u32) -> bool {
    HELD.lock().iter().any(|h| h.2 == code)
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

/// The keys go elsewhere now (login screen, passphrase box): what is held is forgotten, so that no release of a key typed
/// there reaches a program.
pub fn forget() {
    HELD.lock().clear();
}

/// A key event while program window `id` has the keyboard.
pub fn track(id: u32, key: &KeyEvent) {
    if key.source == Source::Serial {
        return; // a serial line has no releases
    }
    if native::peek(id, |w| w.raw_keys) == Some(true) {
        // a virtual machine repeats held keys itself
        let code = crate::input::codes::set1(key);
        if code != 0 && !key.repeat {
            native::post(id, WM_RAW_KEY, code.into(), key.pressed.into());
        }
        return;
    }
    let mut held = HELD.lock();
    let at = held.iter().position(|h| (h.0, h.1) == (key.source, key.code));
    if !key.pressed {
        if let Some(at) = at {
            let code = held.remove(at).2;
            native::post(id, WM_KEYUP, code as u64, 0xC000_0001);
        }
        return;
    }
    // with Ctrl held, letters arrive as control codes
    let control = match key.key {
        c @ '\x01'..='\x1a' if vk(c) == 0 => 0x40 + c as u32,
        _ => 0,
    };
    let alone = modifier(key.source, key.code).max(control);
    let code = if alone != 0 { alone } else { vk(key.key) };
    if code == 0 || at.is_some() || held.len() >= 16 {
        return;
    }
    held.push((key.source, key.code, code));
    if alone != 0 {
        native::post(id, WM_KEYDOWN, alone as u64, 1);
    }
}
