//! The mouse driver of INT 33h: reset, position, buttons and the movement counters ("mickeys") that games read.
//! The host gives relative movement and the buttons; the cursor is the program's to draw.

use super::{Dos, Host};
use crate::vm::Reg;

pub struct Mouse {
    x: i32,
    y: i32,
    /// Movement since the program last asked (function 0Bh).
    dx: i32,
    dy: i32,
    buttons: u8,
    x_range: (i32, i32),
    y_range: (i32, i32),
}

impl Mouse {
    pub fn new() -> Mouse {
        Mouse { x: 320, y: 100, dx: 0, dy: 0, buttons: 0, x_range: (0, 639), y_range: (0, 199) }
    }
}

impl<H: Host> Dos<H> {
    /// Takes what the host saw of the mouse since the last look.
    pub(super) fn pump_mouse(&mut self) {
        if let Some((dx, dy, buttons)) = self.host.poll_mouse() {
            let m = &mut self.mouse;
            m.dx = m.dx.saturating_add(dx);
            m.dy = m.dy.saturating_add(dy);
            m.x = (m.x + dx).clamp(m.x_range.0, m.x_range.1);
            m.y = (m.y + dy).clamp(m.y_range.0, m.y_range.1);
            m.buttons = buttons;
        }
    }

    /// INT 33h.
    pub(super) fn mouse_service(&mut self) {
        self.pump_keys();
        let function = self.reg(Reg::Ax);
        match function {
            0x00 => {
                self.mouse = super::mouse::Mouse::new();
                self.put(Reg::Ax, 0xFFFF); // installed
                self.put(Reg::Bx, 3); // three buttons
            }
            0x01 | 0x02 | 0x0A | 0x0C | 0x0D | 0x0E | 0x0F | 0x13 | 0x1A => {} // cursor and ranges of the driver: the program draws
            0x03 => {
                let m = &self.mouse;
                let (b, x, y) = (m.buttons as u16, m.x as u16, m.y as u16);
                self.put(Reg::Bx, b);
                self.put(Reg::Cx, x);
                self.put(Reg::Dx, y);
            }
            0x04 => {
                let (x, y) = (self.reg(Reg::Cx) as i32, self.reg(Reg::Dx) as i32);
                let m = &mut self.mouse;
                m.x = x.clamp(m.x_range.0, m.x_range.1);
                m.y = y.clamp(m.y_range.0, m.y_range.1);
            }
            0x05 | 0x06 => {
                let m = self.mouse.buttons as u16;
                self.put(Reg::Ax, m);
                self.put(Reg::Bx, 0);
                let (x, y) = (self.mouse.x as u16, self.mouse.y as u16);
                self.put(Reg::Cx, x);
                self.put(Reg::Dx, y);
            }
            0x07 | 0x08 => {
                let (a, b) = (self.reg(Reg::Cx) as i16 as i32, self.reg(Reg::Dx) as i16 as i32);
                let range = (a.min(b), a.max(b));
                let m = &mut self.mouse;
                if function == 7 {
                    m.x_range = range;
                } else {
                    m.y_range = range;
                }
                m.x = m.x.clamp(m.x_range.0, m.x_range.1);
                m.y = m.y.clamp(m.y_range.0, m.y_range.1);
            }
            0x0B => {
                let (dx, dy) = (self.mouse.dx as i16 as u16, self.mouse.dy as i16 as u16);
                self.put(Reg::Cx, dx);
                self.put(Reg::Dx, dy);
                self.mouse.dx = 0;
                self.mouse.dy = 0;
            }
            0x24 => {
                self.put(Reg::Bx, 0x0806); // version 8.06
                self.put(Reg::Cx, 0x0400); // PS/2
            }
            _ => {}
        }
        // after a reset, so that no movement reported from here on is forgotten by it
        self.host.use_mouse();
    }
}
