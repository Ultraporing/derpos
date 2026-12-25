//! A toggle switch (on or off); the page draws its label next to it.

use super::rect_access;
use super::{BLACK, Canvas, EDGE, Ev, OFF_EDGE, OFF_FACE, Rect, Ui, Widget, face, focus_ring, hover, is_activate};

pub const WIDTH: i32 = 40;
pub const HEIGHT: i32 = 20;
const ON: u32 = 0x2C8C3C;

pub struct Toggle {
    pub rect: Rect,
    pub on: bool,
    pub enabled: bool,
}

impl Toggle {
    pub fn new() -> Toggle {
        Toggle { rect: Rect::new(0, 0, WIDTH, HEIGHT), on: false, enabled: true }
    }

    fn flip(&mut self) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        self.on = !self.on;
        Ev::Changed
    }
}

impl Widget for Toggle {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let r = Rect::new(self.rect.x, self.rect.y, WIDTH, HEIGHT);
        let body = match (self.enabled, self.on) {
            (false, _) => OFF_FACE,
            (_, true) => ON,
            _ => 0xA0A0A0,
        };
        c.fill(r, body);
        c.frame(r, if self.enabled { EDGE } else { OFF_EDGE });
        let knob = Rect::new(if self.on { r.x + WIDTH - 16 } else { r.x + 2 }, r.y + 2, 14, HEIGHT - 4);
        c.fill(knob, if self.enabled && ui.hover(r) { hover() } else { face() });
        c.frame(knob, BLACK);
        if focused && self.enabled {
            focus_ring(c, Rect::new(r.x - 2, r.y - 2, r.w + 4, r.h + 4));
        }
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        Rect::new(self.rect.x, self.rect.y, WIDTH, HEIGHT).contains(x, y)
    }

    fn press(&mut self, _x: i32, _y: i32) -> Ev {
        self.flip()
    }

    fn key(&mut self, c: char) -> Ev {
        if is_activate(c) { self.flip() } else { Ev::None }
    }
}
