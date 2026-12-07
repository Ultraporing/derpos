//! COM1, 115200 8N1. Text is UTF-8 in both directions.

use crate::cpu::{inb, outb};
use crate::sync::Lock;
use crate::text::Utf8Decoder;

const COM1: u16 = 0x3F8;

/// Decoder state and a second character the last byte completed.
static INPUT: Lock<(Utf8Decoder, Option<char>)> = Lock::new((Utf8Decoder::new(), None));

pub fn init() {
    for (reg, value) in [(1, 0x00), (3, 0x80), (0, 0x01), (1, 0x00), (3, 0x03), (2, 0xC7), (4, 0x03)] {
        outb(COM1 + reg, value);
    }
}

/// Raise the port's interrupt when a byte arrives (OUT2 connects it to the line).
pub fn enable_interrupt() {
    outb(COM1 + 4, 0x0B);
    outb(COM1 + 1, 0x01);
}

pub fn put(byte: u8) {
    for _ in 0..100_000 {
        if inb(COM1 + 5) & 0x20 != 0 {
            break;
        }
    }
    outb(COM1, byte);
}

pub fn put_char(c: char) {
    c.encode_utf8(&mut [0; 4]).bytes().for_each(put);
}

fn get_byte() -> Option<u8> {
    let status = inb(COM1 + 5);
    (status != 0xFF && status & 1 != 0).then(|| inb(COM1))
}

/// The next byte if it arrives within a moment.
fn wait_byte() -> Option<u8> {
    for _ in 0..20_000 {
        if let Some(b) = get_byte() {
            return Some(b);
        }
    }
    None
}

/// What follows `ESC [`: a number and a final byte, as xterm sends cursor and function keys.
fn sequence() -> Option<char> {
    let mut number = 0u32;
    for _ in 0..16 {
        match wait_byte()? {
            digit @ b'0'..=b'9' => number = number.saturating_mul(10).saturating_add((digit - b'0') as u32),
            b';' => {}
            last => return crate::input::encode::from_csi(number, last),
        }
    }
    None
}

/// Submits what has arrived on the port to the input layer, as key presses (a terminal sends no releases).
pub fn poll() {
    for _ in 0..256 {
        let Some(key) = get() else { break };
        // a control code is what Ctrl+letter makes; Enter, Tab, Backspace and Esc are keys of their own
        let ctrl = key.is_ascii_control() && !matches!(key, '\r' | '\n' | '\t' | '\x08' | '\x1b');
        crate::input::submit(crate::input::Event::Key(crate::input::KeyEvent {
            source: crate::input::Source::Serial,
            code: 0,
            key,
            pressed: true,
            repeat: false,
            mods: crate::input::Mods::of(0).with(crate::input::Mods::CTRL, ctrl),
        }));
    }
}

/// Next character received.
fn get() -> Option<char> {
    let mut input = INPUT.lock();
    if let Some(c) = input.1.take() {
        return Some(c);
    }
    while let Some(byte) = get_byte() {
        if byte == 0x1B {
            // a cursor or function key arrives as ESC [ ... or ESC O ..., all at once; a lone ESC is Escape
            let next = wait_byte();
            if next == Some(b'[') {
                match sequence() {
                    Some(key) => return Some(key),
                    None => continue, // other keys with a sequence are ignored
                }
            }
            if next == Some(b'O') {
                match wait_byte().and_then(crate::input::encode::from_ss3) {
                    Some(key) => return Some(key),
                    None => continue,
                }
            }
            if let Some(b) = next {
                // not a sequence: the byte is an ordinary one
                if let [_, Some(c)] | [Some(c), _] = input.0.push(b) {
                    input.1 = Some(c);
                }
            }
            return Some('');
        }
        match input.0.push(byte) {
            [Some(first), second] => {
                input.1 = second;
                return Some(first);
            }
            [None, Some(c)] => return Some(c),
            [None, None] => {}
        }
    }
    None
}
