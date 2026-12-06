//! PS/2 controller input, polled. Keyboard and mouse share port 0x60, so this
//! is the only reader: status bit 5 tells whose byte it is. Keyboard: scancode
//! set 1, German layout.

use crate::cpu::inb;
use crate::sync::Lock;
use alloc::collections::VecDeque;

// Index = scancode 0x00..0x39, '\0': no character
const NORMAL: &str = "\0\x1b1234567890ß'\x08\tqwertzuiopü+\n\0asdfghjklöä^\0#yxcvbnm,.-\0*\0 ";
const SHIFTED: &str = "\0\x1b!\"§$%&/()=?`\x08\tQWERTZUIOPÜ*\n\0ASDFGHJKLÖÄ°\0'YXCVBNM;:_\0*\0 ";

struct Keyboard {
    typed: VecDeque<char>,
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

fn altgr(code: u8) -> char {
    match code {
        0x03 => '²',
        0x04 => '³',
        0x08 => '{',
        0x09 => '[',
        0x0A => ']',
        0x0B => '}',
        0x0C => '\\',
        0x10 => '@',
        0x12 => '€',
        0x1B => '~',
        0x32 => 'µ',
        0x56 => '|',
        _ => '\0',
    }
}

impl Keyboard {
    fn translate(&mut self, byte: u8) -> char {
        if byte == 0xE0 {
            self.extended = true;
            return '\0';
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
            (true, 0x1C) => return '\n', // keypad enter
            (true, 0x35) => return '/',  // keypad slash
            (true, 0x48) => return crate::text::UP,
            (true, 0x50) => return crate::text::DOWN,
            (true, _) => {}
            _ if self.altgr || (self.ctrl && self.alt) => return altgr(code),
            (false, 0..=57) => {
                let at = |table: &str| table.chars().nth(code as usize).unwrap_or('\0');
                let normal = at(NORMAL);
                let letter = normal.is_ascii_lowercase() || ['ü', 'ä', 'ö'].contains(&normal);
                let shift = self.shift != (self.caps_lock && letter);
                return if shift { at(SHIFTED) } else { normal };
            }
            (false, 0x56) => return if self.shift { '>' } else { '<' },
            _ => {}
        }
        '\0'
    }
}

/// A scancode byte from the keyboard.
pub fn byte(byte: u8) {
    let mut k = KEYBOARD.lock();
    let c = k.translate(byte);
    if c != '\0' && k.typed.len() < 64 {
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
pub fn get() -> Option<char> {
    poll();
    KEYBOARD.lock().typed.pop_front()
}
