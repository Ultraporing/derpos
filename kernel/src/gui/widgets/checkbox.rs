//! A check box with its text to the right.

use super::{BLACK, Canvas, Ev, FIELD, OFF_TEXT, Rect, Ui, Widget, focus_ring, is_activate, rect_access, sunken};
use alloc::string::String;

pub struct Checkbox {
    pub rect: Rect,
    pub text: String,
    pub checked: bool,
    pub enabled: bool,
}

impl Checkbox {
    pub fn new(text: &str) -> Checkbox {
        Checkbox { rect: Rect::new(0, 0, 0, 20), text: String::from(text), checked: false, enabled: true }
    }

    fn toggle(&mut self) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        self.checked = !self.checked;
        Ev::Changed
    }
}

impl Widget for Checkbox {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let r = self.rect;
        let b = Rect::new(r.x, r.y + (r.h - 14) / 2, 14, 14);
        let color = if self.enabled { BLACK } else { OFF_TEXT };
        sunken(c, b, if ui.pressed(r) { 0xD0D0D0 } else { FIELD });
        if self.checked {
            // a tick: a short and a long stroke
            for k in 0..3 {
                c.fill(Rect::new(b.x + 3 + k, b.y + 6 + k, 1, 2), color);
            }
            for k in 0..5 {
                c.fill(Rect::new(b.x + 6 + k, b.y + 8 - k, 1, 2), color);
            }
        }
        c.label(r.x + 22, r.y + (r.h - 16) / 2, &self.text, ((r.w - 22) / 8).max(0), color);
        if focused && self.enabled {
            focus_ring(c, Rect::new(r.x + 18, r.y, r.w - 18, r.h));
        }
    }

    fn press(&mut self, _x: i32, _y: i32) -> Ev {
        self.toggle()
    }

    fn key(&mut self, c: char) -> Ev {
        if c == ' ' { self.toggle() } else { Ev::None }
    }
}
