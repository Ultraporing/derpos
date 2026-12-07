//! PS/2 scancode set 1 as key events: prefixes, press and release, auto repeat. The characters come
//! from the keyboard driver's layout; this adds the keys that have none.

use super::{Event, KeyEvent, Mods, Source, submit};
use crate::sync::Lock;
use crate::text;

struct State {
    extended: bool,
    /// Bytes of a Pause sequence still to come.
    skip: u8,
    /// Keys that are held, by code (bit 7 set: extended).
    down: [u64; 4],
}

static STATE: Lock<State> = Lock::new(State { extended: false, skip: 0, down: [0; 4] });

/// The cursor and function keys the layout tables have no character for.
fn special(code: u16) -> char {
    match code {
        0x152 => text::INSERT,
        0x149 => text::PAGE_UP,
        0x151 => text::PAGE_DOWN,
        0x3B..=0x44 => text::function(code as usize - 0x3B + 1),
        0x57 => text::function(11),
        0x58 => text::function(12),
        _ => '\0',
    }
}

/// A byte of the keyboard, with the character the driver made of it and the modifiers after it.
pub fn feed(byte: u8, translated: char, mods: Mods) {
    // answers of the keyboard to commands, not keys
    if matches!(byte, 0x00 | 0xFA | 0xFE | 0xFF) {
        return;
    }
    let (code, pressed, repeat) = {
        let mut s = STATE.lock();
        if s.skip > 0 {
            s.skip -= 1;
            return;
        }
        match byte {
            0xE0 => {
                s.extended = true;
                return;
            }
            0xE1 => {
                s.skip = 5;
                return;
            }
            _ => {}
        }
        let extended = core::mem::take(&mut s.extended);
        let pressed = byte & 0x80 == 0;
        let bit = (byte & 0x7F) as usize | (extended as usize) << 7;
        let was_down = s.down[bit / 64] >> (bit % 64) & 1 != 0;
        if pressed {
            s.down[bit / 64] |= 1 << (bit % 64);
        } else {
            s.down[bit / 64] &= !(1 << (bit % 64));
        }
        ((byte & 0x7F) as u16 | (extended as u16) << 8, pressed, pressed && was_down)
    };
    let key = match (pressed, translated) {
        (false, _) => '\0',
        (true, '\0') => special(code),
        (true, c) => c,
    };
    submit(Event::Key(KeyEvent { source: Source::Ps2, code, key, pressed, repeat, mods }));
}
