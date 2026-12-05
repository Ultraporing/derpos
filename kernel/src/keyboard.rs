//! PS/2 controller input, polled. Keyboard and mouse share port 0x60, so this
//! is the only reader: status bit 5 tells whose byte it is. Keyboard: scancode
//! set 1, German layout, characters in CP437.

use crate::cpu::inb;
use crate::sync::Lock;
use alloc::collections::VecDeque;

// Index = scancode 0x00..0x39, CP437
const NORMAL: &[u8; 58] = b"\0\x1b1234567890\xe1'\x08\tqwertzuiop\x81+\n\0asdfghjkl\x94\x84^\0#yxcvbnm,.-\0*\0 ";
const SHIFTED: &[u8; 58] = b"\0\x1b!\"\x15$%&/()=?`\x08\tQWERTZUIOP\x9a*\n\0ASDFGHJKL\x99\x8e\xf8\0'YXCVBNM;:_\0*\0 ";

struct Keyboard {
    typed: VecDeque<u8>,
    extended: bool, // last byte was the 0xE0 prefix
    shift: bool,
    ctrl: bool,
    alt: bool,
    altgr: bool,
    caps_lock: bool,
}

static KEYBOARD: Lock<Keyboard> = Lock::new(Keyboard {
    typed: VecDeque::new(),
    extended: false,
    shift: false,
    ctrl: false,
    alt: false,
    altgr: false,
    caps_lock: false,
});

fn altgr(code: u8) -> u8 {
    match code {
        0x03 => 0xFD, // superscript two
        0x08 => b'{',
        0x09 => b'[',
        0x0A => b']',
        0x0B => b'}',
        0x0C => b'\\',
        0x10 => b'@',
        0x1B => b'~',
        0x32 => 0xE6, // micro
        0x56 => b'|',
        _ => 0,
    }
}

impl Keyboard {
    fn translate(&mut self, byte: u8) -> u8 {
        if byte == 0xE0 {
            self.extended = true;
            return 0;
        }
        let extended = core::mem::take(&mut self.extended);
        let (code, down) = (byte & 0x7F, byte & 0x80 == 0);
        match (extended, code) {
            (false, 0x2A | 0x36) => self.shift = down,
            (_, 0x1D) => self.ctrl = down,
            (false, 0x38) => self.alt = down,
            (true, 0x38) => self.altgr = down,
            (false, 0x3A) if down => self.caps_lock = !self.caps_lock,
            _ if !down => {}
            (true, 0x1C) => return b'\n', // keypad enter
            (true, 0x35) => return b'/',  // keypad slash
            (true, _) => {}
            _ if self.altgr || (self.ctrl && self.alt) => return altgr(code),
            (false, 0..=57) => {
                let normal = NORMAL[code as usize];
                let letter = normal.is_ascii_lowercase() || [0x81, 0x84, 0x94].contains(&normal);
                let shift = self.shift != (self.caps_lock && letter);
                return if shift { SHIFTED[code as usize] } else { normal };
            }
            (false, 0x56) => return if self.shift { b'>' } else { b'<' },
            _ => {}
        }
        0
    }
}

/// A scancode byte from the keyboard.
pub fn byte(byte: u8) {
    let mut k = KEYBOARD.lock();
    let c = k.translate(byte);
    if c != 0 && k.typed.len() < 64 {
        k.typed.push_back(c);
    }
}

/// Empties the controller's output buffer, dispatching to keyboard and mouse.
pub fn poll() {
    for _ in 0..64 {
        let status = inb(0x64);
        if status == 0xFF || status & 1 == 0 {
            break;
        }
        let data = inb(0x60);
        if status & 0x20 != 0 {
            crate::gui::mouse::ps2_byte(data);
        } else {
            byte(data);
        }
    }
}

/// Next character typed on the PS/2 keyboard.
pub fn get() -> Option<u8> {
    poll();
    KEYBOARD.lock().typed.pop_front()
}
