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

/// Next character received.
pub fn get() -> Option<char> {
    let mut input = INPUT.lock();
    if let Some(c) = input.1.take() {
        return Some(c);
    }
    while let Some(byte) = get_byte() {
        if byte == 0x1B {
            // an arrow key arrives as ESC [ A or ESC [ B, all at once; a lone ESC is Escape
            let next = wait_byte();
            if next == Some(b'[') {
                match wait_byte() {
                    Some(b'A') => return Some(crate::text::UP),
                    Some(b'B') => return Some(crate::text::DOWN),
                    _ => continue, // other keys with a sequence are ignored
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
