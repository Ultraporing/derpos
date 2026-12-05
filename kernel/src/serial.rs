//! COM1, 115200 8N1.

use crate::cpu::{inb, outb};

const COM1: u16 = 0x3F8;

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

pub fn get() -> Option<u8> {
    let status = inb(COM1 + 5);
    (status != 0xFF && status & 1 != 0).then(|| inb(COM1))
}
