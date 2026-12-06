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

/// Next character received.
pub fn get() -> Option<char> {
    let mut input = INPUT.lock();
    if let Some(c) = input.1.take() {
        return Some(c);
    }
    while let Some(byte) = get_byte() {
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
