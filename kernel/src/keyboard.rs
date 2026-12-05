//! PS/2 keyboard, polled, scancode set 1, German layout.

use crate::cpu::inb;
use core::sync::atomic::{AtomicBool, Ordering};

// Index = scancode 0x00..0x39, CP437
const NORMAL: &[u8; 58] = b"\0\x1b1234567890\xe1'\x08\tqwertzuiop\x81+\n\0asdfghjkl\x94\x84^\0#yxcvbnm,.-\0*\0 ";
const SHIFTED: &[u8; 58] = b"\0\x1b!\"\x15$%&/()=?`\x08\tQWERTZUIOP\x9a*\n\0ASDFGHJKL\x99\x8e\xf8\0'YXCVBNM;:_\0*\0 ";

static SHIFT: AtomicBool = AtomicBool::new(false);

pub fn get() -> Option<u8> {
    let status = inb(0x64);
    if status == 0xFF || status & 1 == 0 {
        return None;
    }
    let code = inb(0x60);
    if status & 0x20 != 0 {
        return None; // mouse data
    }
    if code & 0x7F == 0x2A || code & 0x7F == 0x36 {
        SHIFT.store(code & 0x80 == 0, Ordering::Relaxed);
        return None;
    }
    let shift = SHIFT.load(Ordering::Relaxed);
    let c = match code {
        0..=57 => if shift { SHIFTED[code as usize] } else { NORMAL[code as usize] },
        0x56 => if shift { b'>' } else { b'<' },
        _ => 0,
    };
    (c != 0).then_some(c)
}
