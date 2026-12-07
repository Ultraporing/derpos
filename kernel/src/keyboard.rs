//! PS/2 controller input, polled. Keyboard and mouse share port 0x60, so this
//! is the only reader: status bit 5 tells whose byte it is. Keyboard: scancode
//! set 1, the characters come from `keymap` (German layout until it is changed).

use crate::cpu::inb;
use crate::keymap::{self, Mods, Switcher};
use crate::sync::Lock;
use alloc::collections::VecDeque;

struct Keyboard {
    typed: VecDeque<char>,
    extended: bool, // last byte was the 0xE0 prefix
    shift: bool,
    ctrl: bool,
    alt: bool,
    altgr: bool,
    caps_lock: bool,
    num_lock: bool,
    dead: Option<char>, // a dead key (accent) waiting for its letter
    switcher: Switcher,
}

static KEYBOARD: Lock<Keyboard> = Lock::new(Keyboard {
    typed: VecDeque::new(),
    extended: false,
    shift: false,
    ctrl: false,
    alt: false,
    altgr: false,
    caps_lock: false,
    num_lock: true,
    dead: None,
    switcher: Switcher::new(),
});

impl Keyboard {
    fn translate(&mut self, byte: u8) -> char {
        if byte == 0xE0 {
            self.extended = true;
            return '\0';
        }
        let extended = core::mem::take(&mut self.extended);
        let (code, down) = (byte & 0x7F, byte & 0x80 == 0);
        if self.switcher.feed(extended, code, down, keymap::shortcut()) {
            keymap::next(); // Alt+Shift or Super+Space: the next layout
            if code == 0x39 {
                return '\0'; // the space of Super+Space belongs to the shortcut
            }
            // the release of Alt or Shift goes on below, so that the modifier is not left pressed
        }
        match (extended, code) {
            (false, 0x2A | 0x36) => self.shift = down,
            (_, 0x1D) => self.ctrl = down,
            (false, 0x38) => self.alt = down,
            (true, 0x38) => self.altgr = down,
            (false, 0x3A) if down => self.caps_lock = !self.caps_lock,
            (false, 0x45) if down => self.num_lock = !self.num_lock,
            _ if !down => {}
            (true, 0x1C) => return '\n', // keypad enter
            (true, 0x35) => return '/',  // keypad slash
            (true, 0x48) => return crate::text::UP,
            (true, 0x50) => return crate::text::DOWN,
            (true, 0x4B) => return crate::text::LEFT,
            (true, 0x4D) => return crate::text::RIGHT,
            (true, 0x53) => return crate::text::DELETE,
            (true, 0x47) => return crate::text::HOME,
            (true, 0x4F) => return crate::text::END,
            (true, _) => {}
            (false, _) if self.ctrl && !self.alt && !self.altgr => {
                // Ctrl+letter is the control code (Ctrl+S is 0x13), by the letter the layout puts on that key
                if let Some(c) = keymap::control(keymap::current_layout(), code) {
                    return c;
                }
            }
            (false, _) => {
                let altgr = self.altgr || (self.ctrl && self.alt);
                let mods = Mods { shift: self.shift, altgr, caps_lock: self.caps_lock, num_lock: self.num_lock };
                if let Some(typed) = keymap::translate(keymap::current_layout(), code, mods, &mut self.dead) {
                    if let Some(second) = typed.second {
                        self.typed.push_back(typed.first);
                        return second;
                    }
                    return typed.first;
                }
            }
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
