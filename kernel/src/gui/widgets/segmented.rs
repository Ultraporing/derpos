//! A segmented control: a row of buttons of which one is chosen ("24-hour | AM/PM").

use super::rect_access;
use super::{BLACK, Canvas, EDGE, Ev, OFF_TEXT, Rect, Ui, Widget, centered, face, focus_ring, hover, selected};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Segmented {
    pub rect: Rect,
    pub items: Vec<String>,
    pub selected: usize,
    pub enabled: bool,
}

impl Segmented {
    pub fn new(items: &[&str]) -> Segmented {
        Segmented {
            rect: Rect::new(0, 0, 0, 24),
            items: items.iter().map(|s| String::from(*s)).collect(),
            selected: 0,
            enabled: true,
        }
    }

    fn cell(&self, n: usize) -> Rect {
        let count = self.items.len().max(1) as i32;
        let (x0, x1) = (self.rect.w * n as i32 / count, self.rect.w * (n as i32 + 1) / count);
        Rect::new(self.rect.x + x0, self.rect.y, x1 - x0, self.rect.h)
    }

    fn choose(&mut self, n: usize) -> Ev {
        if !self.enabled || n >= self.items.len() || n == self.selected {
            return Ev::None;
        }
        self.selected = n;
        Ev::Changed
    }
}

impl Widget for Segmented {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        for (n, item) in self.items.iter().enumerate() {
            let cell = self.cell(n);
            let on = n == self.selected;
            let face = if on {
                selected()
            } else if self.enabled && ui.hover(cell) {
                hover()
            } else {
                face()
            };
            c.fill(cell, face);
            c.frame(cell, EDGE);
            let color = if !self.enabled {
                OFF_TEXT
            } else if on {
                0xFFFFFF
            } else {
                BLACK
            };
            centered(c, cell, item, color);
        }
        if focused && self.enabled {
            focus_ring(c, self.cell(self.selected));
        }
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        match (0..self.items.len()).find(|&n| self.cell(n).contains(x, y)) {
            Some(n) => self.choose(n),
            None => Ev::None,
        }
    }

    fn key(&mut self, c: char) -> Ev {
        match c {
            text::LEFT | text::UP => self.choose(self.selected.saturating_sub(1)),
            text::RIGHT | text::DOWN => self.choose(self.selected + 1),
            _ => Ev::None,
        }
    }
}
