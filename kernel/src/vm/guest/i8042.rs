//! The PC's keyboard controller (ports 0x60 and 0x64) with a PS/2 keyboard and mouse, as far as Linux needs them.
//! Keys are handed in as set 1 codes (the controller's translation, which Linux leaves on). Every queue is bounded,
//! and the guest's commands change nothing but this state. Uses nothing of the kernel, so `derptool` tests it.

extern crate alloc;

use alloc::collections::VecDeque;

/// Bytes that may wait for the guest.
const ROOM: usize = 256;
/// Movement that waits for the next mouse packet is kept within this.
const FAR: i32 = 4096;

/// What the user did, for the guest.
#[derive(Clone, Copy)]
pub enum Report {
    /// A set 1 make code, 0x100 added for the keys with the 0xE0 prefix.
    Key { code: u16, pressed: bool },
    /// Movement (y grows downwards), the buttons held (left, right, middle) and wheel steps (away from the user).
    Mouse { dx: i32, dy: i32, buttons: u8, wheel: i32 },
}

#[derive(Clone, Copy, Default)]
struct Mouse {
    enabled: bool,
    /// The last three sample rates: 200, 100, 80 switches the wheel on.
    rates: [u8; 3],
    wheel_mode: bool,
    dx: i32,
    dy: i32,
    wheel: i32,
    buttons: u8,
    sent: u8,
}

pub struct I8042 {
    /// (byte, from the mouse)
    out: VecDeque<(u8, bool)>,
    config: u8,
    /// A controller command that waits for its data byte.
    command: u8,
    keyboard_command: u8,
    mouse_command: u8,
    scanning: bool,
    mouse: Mouse,
    last: u8,
}

impl Default for I8042 {
    fn default() -> I8042 {
        I8042 {
            out: VecDeque::new(),
            config: 0x47, // both interrupts, system flag, translation
            command: 0,
            keyboard_command: 0,
            mouse_command: 0,
            scanning: true,
            mouse: Mouse::default(),
            last: 0,
        }
    }
}

impl I8042 {
    fn push(&mut self, byte: u8, aux: bool) {
        if self.out.len() < ROOM {
            self.out.push_back((byte, aux));
        }
    }

    fn answer(&mut self, bytes: &[u8], aux: bool) {
        bytes.iter().for_each(|&b| self.push(b, aux));
    }

    /// Port 0x64: the system flag, the keyboard not locked, and whether a byte waits.
    pub fn status(&self) -> u8 {
        match self.out.front() {
            Some(&(_, aux)) => 0x15 | if aux { 0x20 } else { 0 },
            None => 0x14,
        }
    }

    /// Port 0x60.
    pub fn data(&mut self) -> u8 {
        if let Some((byte, _)) = self.out.pop_front() {
            self.last = byte;
        }
        self.packet();
        self.last
    }

    /// The levels of interrupt lines 1 and 12.
    pub fn interrupts(&self) -> (bool, bool) {
        match self.out.front() {
            Some(&(_, false)) => (self.config & 1 != 0, false),
            Some(&(_, true)) => (false, self.config & 2 != 0),
            None => (false, false),
        }
    }

    /// A write to port 0x64 (the reset command is the caller's).
    pub fn control(&mut self, value: u8) {
        self.command = 0;
        match value {
            0x20 => self.push(self.config, false),
            0x60 | 0xD1..=0xD4 => self.command = value,
            0xA7 => self.config |= 0x20,
            0xA8 => self.config &= !0x20,
            0xA9 | 0xAB => self.push(0, false), // the port is fine
            0xAA => self.push(0x55, false),
            0xAD => self.config |= 0x10,
            0xAE => self.config &= !0x10,
            _ => {}
        }
    }

    /// A write to port 0x60.
    pub fn write(&mut self, value: u8) {
        match core::mem::take(&mut self.command) {
            0x60 => self.config = value,
            0xD2 => self.push(value, false),
            0xD3 => self.push(value, true),
            0xD4 => self.to_mouse(value),
            0xD1 => {}
            _ => self.to_keyboard(value),
        }
    }

    fn to_keyboard(&mut self, value: u8) {
        match core::mem::take(&mut self.keyboard_command) {
            0xF0 if value == 0 => self.answer(&[0xFA, 0x02], false),
            0xED | 0xF0 | 0xF3 => self.push(0xFA, false),
            _ => match value {
                0xEE => self.push(0xEE, false),
                0xF2 => self.answer(&[0xFA, 0xAB, 0x41], false),
                0xFF => {
                    self.scanning = true;
                    self.answer(&[0xFA, 0xAA], false);
                }
                _ => {
                    match value {
                        0xED | 0xF0 | 0xF3 => self.keyboard_command = value,
                        0xF4 => self.scanning = true,
                        0xF5 => self.scanning = false,
                        _ => {}
                    }
                    self.push(0xFA, false);
                }
            },
        }
    }

    fn to_mouse(&mut self, value: u8) {
        let m = &mut self.mouse;
        match core::mem::take(&mut self.mouse_command) {
            0xF3 => {
                m.rates = [m.rates[1], m.rates[2], value];
                m.wheel_mode |= m.rates == [200, 100, 80];
                self.push(0xFA, true);
            }
            0xE8 => self.push(0xFA, true),
            _ => match value {
                0xFF => {
                    *m = Mouse::default();
                    self.answer(&[0xFA, 0xAA, 0x00], true);
                }
                0xF2 => {
                    let id = if m.wheel_mode { 3 } else { 0 };
                    self.answer(&[0xFA, id], true);
                }
                0xE9 => {
                    let state = u8::from(m.enabled) << 5;
                    self.answer(&[0xFA, state, 2, 100], true);
                }
                0xEB => {
                    self.push(0xFA, true);
                    self.send_packet();
                }
                _ => {
                    match value {
                        0xE8 | 0xF3 => self.mouse_command = value,
                        0xF4 => m.enabled = true,
                        0xF5 | 0xF6 => m.enabled = false,
                        _ => {}
                    }
                    self.push(0xFA, true);
                }
            },
        }
    }

    /// Takes what the user did.
    pub fn report(&mut self, report: Report) {
        match report {
            Report::Key { code, pressed } => {
                let make = (code & 0x7F) as u8;
                if make == 0 || !self.scanning || self.config & 0x10 != 0 || self.out.len() + 2 > ROOM {
                    return;
                }
                if code & 0x100 != 0 {
                    self.push(0xE0, false);
                }
                self.push(make | if pressed { 0 } else { 0x80 }, false);
            }
            Report::Mouse { dx, dy, buttons, wheel } => {
                let m = &mut self.mouse;
                if !m.enabled {
                    return;
                }
                m.dx = m.dx.saturating_add(dx).clamp(-FAR, FAR);
                m.dy = m.dy.saturating_add(dy).clamp(-FAR, FAR);
                m.wheel = m.wheel.saturating_add(wheel).clamp(-8, 7);
                m.buttons = buttons & 7;
                self.packet();
            }
        }
    }

    /// Makes the next mouse packet, once the one before was read: movement in between adds up.
    fn packet(&mut self) {
        let m = &self.mouse;
        let news = m.dx != 0 || m.dy != 0 || m.wheel != 0 || m.buttons != m.sent;
        if m.enabled && news && !self.out.iter().any(|b| b.1) && self.out.len() + 4 <= ROOM {
            self.send_packet();
        }
    }

    fn send_packet(&mut self) {
        let m = &mut self.mouse;
        // the mouse counts upwards
        let (x, y) = (m.dx.clamp(-255, 255), (-m.dy).clamp(-255, 255));
        let flags = 0x08 | m.buttons | u8::from(x < 0) << 4 | u8::from(y < 0) << 5;
        let wheel = -core::mem::take(&mut m.wheel);
        m.dx -= x;
        m.dy += y;
        m.sent = m.buttons;
        let with_wheel = m.wheel_mode;
        self.answer(&[flags, x as u8, y as u8], true);
        if with_wheel {
            self.push(wheel as u8, true);
        }
    }
}
