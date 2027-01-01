//! The keys of a DOS program: a key event as its scan code and character.

use crate::input::{KeyEvent, Mods, Source};
use crate::vm::dos::GuestKey;

/// A character from a script as a key press.
pub(super) fn typed_key(c: char) -> KeyEvent {
    KeyEvent { source: Source::Serial, code: 0, key: c, pressed: true, repeat: false, mods: Mods::NONE }
}

/// The scan code (set 1) and whether it is an 0xE0 key, for the keys that matter to DOS programs.
fn scan_of(key: &KeyEvent) -> Option<(u8, bool)> {
    use crate::text::*;
    let by_char = match key.key {
        UP => Some((0x48, true)),
        DOWN => Some((0x50, true)),
        LEFT => Some((0x4B, true)),
        RIGHT => Some((0x4D, true)),
        HOME => Some((0x47, true)),
        END => Some((0x4F, true)),
        PAGE_UP => Some((0x49, true)),
        PAGE_DOWN => Some((0x51, true)),
        INSERT => Some((0x52, true)),
        DELETE => Some((0x53, true)),
        _ => None,
    };
    if by_char.is_some() {
        return by_char;
    }
    match key.source {
        Source::Ps2 => Some((key.code as u8, key.code > 0xFF)),
        Source::Usb => match key.code {
            0xE0 | 0xE4 => Some((0x1D, key.code == 0xE4)),
            0xE1 => Some((0x2A, false)),
            0xE5 => Some((0x36, false)),
            0xE2 | 0xE6 => Some((0x38, key.code == 0xE6)),
            0x3A..=0x43 => Some((0x3B + (key.code - 0x3A) as u8, false)), // F1 to F10
            0x44 => Some((0x57, false)),
            0x45 => Some((0x58, false)),
            code => crate::keymap::usage_to_scancode(code as u8).map(|s| (s, false)),
        },
        Source::Serial => match key.key {
            c if c.is_ascii() && c != '\0' => Some((scan_for_ascii(c as u8), false)),
            _ => None,
        },
    }
}

pub(super) fn scan_for_ascii(c: u8) -> u8 {
    const ROWS: [(&[u8], u8); 3] = [(b"qwertyuiop", 0x10), (b"asdfghjkl", 0x1E), (b"zxcvbnm", 0x2C)];
    let lower = c.to_ascii_lowercase();
    for (row, first) in ROWS {
        if let Some(at) = row.iter().position(|&k| k == lower) {
            return first + at as u8;
        }
    }
    match c {
        b'1'..=b'9' => 2 + (c - b'1'),
        b'0' => 11,
        b'\r' | b'\n' => 0x1C,
        27 => 1,
        b' ' => 0x39,
        8 => 0x0E,
        b'\t' => 0x0F,
        _ => 0,
    }
}

pub(super) fn guest_key(key: &KeyEvent) -> Option<GuestKey> {
    let (scan, extended) = scan_of(key)?;
    let ascii = match key.key {
        '\n' => b'\r',
        c if c.is_ascii() && c != '\0' => c as u8,
        _ => 0,
    };
    Some(GuestKey { ascii, scan, extended, pressed: key.pressed })
}
