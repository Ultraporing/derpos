//! A push button: an Enter, a Space or a click activates it.

use super::{BLACK, Canvas, EDGE, Ev, OFF_EDGE, OFF_FACE, OFF_TEXT, Rect, Ui, Widget, face, hover, pressed};
use super::{centered, focus_ring, is_activate, rect_access};
use alloc::string::String;

pub struct Button {
    pub rect: Rect,
    pub text: String,
    pub enabled: bool,
}

impl Button {
    pub fn new(text: &str) -> Button {
        Button { rect: Rect::new(0, 0, 0, 0), text: String::from(text), enabled: true }
    }
}

impl Widget for Button {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let face = match (self.enabled, ui.pressed(self.rect), ui.hover(self.rect)) {
            (false, _, _) => OFF_FACE,
            (_, true, _) => pressed(),
            (_, _, true) => hover(),
            _ => face(),
        };
        c.fill(self.rect, face);
        c.frame(self.rect, if self.enabled { EDGE } else { OFF_EDGE });
        centered(c, self.rect, &self.text, if self.enabled { BLACK } else { OFF_TEXT });
        if focused && self.enabled {
            focus_ring(c, self.rect);
        }
    }

    fn press(&mut self, _x: i32, _y: i32) -> Ev {
        if self.enabled { Ev::Activated } else { Ev::None }
    }

    fn key(&mut self, c: char) -> Ev {
        if self.enabled && is_activate(c) { Ev::Activated } else { Ev::None }
    }
}
