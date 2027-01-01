//! PS/2 controller input, polled. Keyboard and mouse share port 0x60, so this
//! is the only reader: status bit 5 tells whose byte it is. Keyboard: scancode
//! set 1, the characters come from `keymap` (German layout until it is changed).
//! The layout switch (Alt+Shift, Super+Space) is a hook of the input layer, not part of this driver.

use crate::cpu::inb;
use crate::input::Mods;
use crate::keymap;
use crate::sync::Lock;

struct Keyboard {
    extended: bool, // last byte was the 0xE0 prefix
    shift: bool,
    ctrl: bool,
    alt: bool,
    altgr: bool,
    caps_lock: bool,
    num_lock: bool,
    dead: Option<char>, // a dead key (accent) waiting for its letter
}

static KEYBOARD: Lock<Keyboard> = Lock::new(Keyboard {
    extended: false,
    shift: false,
    ctrl: false,
    alt: false,
    altgr: false,
    caps_lock: false,
    num_lock: true,
    dead: None,
});

impl Keyboard {
    /// The character of a byte, and a character that comes before it (a dead key that could not combine).
    fn translate(&mut self, byte: u8) -> (char, Option<char>) {
        if byte == 0xE0 {
            self.extended = true;
            return ('\0', None);
        }
        let extended = core::mem::take(&mut self.extended);
        let (code, down) = (byte & 0x7F, byte & 0x80 == 0);
        match (extended, code) {
            (false, 0x2A | 0x36) => self.shift = down,
            (_, 0x1D) => self.ctrl = down,
            (false, 0x38) => self.alt = down,
            (true, 0x38) => self.altgr = down,
            (false, 0x3A) if down => {
                self.caps_lock = !self.caps_lock;
                keymap::set_caps_lock(self.caps_lock);
            }
            (false, 0x45) if down => self.num_lock = !self.num_lock,
            _ if !down => {}
            (true, 0x1C) => return ('\n', None), // keypad enter
            (true, 0x35) => return ('/', None),  // keypad slash
            (true, 0x48) => return (crate::text::UP, None),
            (true, 0x50) => return (crate::text::DOWN, None),
            (true, 0x4B) => return (crate::text::LEFT, None),
            (true, 0x4D) => return (crate::text::RIGHT, None),
            (true, 0x53) => return (crate::text::DELETE, None),
            (true, 0x47) => return (crate::text::HOME, None),
            (true, 0x4F) => return (crate::text::END, None),
            (true, _) => {}
            (false, _) if self.ctrl && !self.alt && !self.altgr => {
                // Ctrl+letter is the control code (Ctrl+S is 0x13), by the letter the layout puts on that key
                if let Some(c) = keymap::control(keymap::current_layout(), code) {
                    return (c, None);
                }
            }
            (false, _) => {
                let altgr = self.altgr || (self.ctrl && self.alt);
                let mods =
                    keymap::Mods { shift: self.shift, altgr, caps_lock: self.caps_lock, num_lock: self.num_lock };
                if let Some(typed) = keymap::translate(keymap::current_layout(), code, mods, &mut self.dead) {
                    return match typed.second {
                        Some(second) => (second, Some(typed.first)),
                        None => (typed.first, None),
                    };
                }
            }
        }
        ('\0', None)
    }
}

/// A scancode byte from the keyboard.
pub fn byte(byte: u8) {
    let (c, before, mods) = {
        let mut k = KEYBOARD.lock();
        let (c, before) = k.translate(byte);
        let mods = Mods::of(0)
            .with(Mods::SHIFT, k.shift)
            .with(Mods::CTRL, k.ctrl)
            .with(Mods::ALT, k.alt)
            .with(Mods::ALTGR, k.altgr);
        (c, before, mods)
    };
    if let Some(first) = before {
        crate::input::send_char(crate::input::focus(), first);
    }
    crate::input::ps2::feed(byte, c, mods);
}

/// Sends one byte to the keyboard and waits for its ACK; other bytes that arrive meanwhile go where they belong.
/// Only inside `input::exclusive` (nobody else reads the port then).
fn send(value: u8) -> bool {
    let free = crate::cpu::Deadline::after_ms(100);
    while inb(0x64) & 2 != 0 {
        if free.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    crate::cpu::outb(0x60, value);
    let end = crate::cpu::Deadline::after_ms(100);
    while !end.expired() {
        let status = inb(0x64);
        if status & 1 == 0 {
            core::hint::spin_loop();
            continue;
        }
        let data = inb(0x60);
        match (status & 0x20 != 0, data) {
            (true, _) => crate::gui::mouse::ps2_byte(data),
            (false, 0xFA) => return true,
            (false, 0xFE) => return false, // resend: the keyboard did not take it
            (false, _) => byte(data),
        }
    }
    false
}

/// Sets the keyboard's own key repeat (command 0xF3, `input::repeat::ps2_byte`). Nothing without a controller.
pub fn typematic(value: u8) {
    if inb(0x64) != 0xFF && send(0xF3) {
        send(value);
    }
}

/// Lets the controller raise its two interrupts (bit 0: keyboard, bit 1: mouse). False without a controller.
pub fn enable_interrupts() -> bool {
    crate::gui::mouse::configure(|config| config | 0x03)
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
