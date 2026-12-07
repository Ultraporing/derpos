//! A group of radio buttons, one per row; the arrow keys move the choice.

use super::{BLACK, Canvas, Ev, FIELD, OFF_TEXT, ROW, Rect, Ui, Widget, focus_ring, rect_access, sunken};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

pub struct RadioGroup {
    pub rect: Rect,
    pub items: Vec<String>,
    pub selected: usize,
    pub enabled: bool,
}

impl RadioGroup {
    pub fn new(items: &[&str]) -> RadioGroup {
        RadioGroup {
            rect: Rect::new(0, 0, 0, 0),
            items: items.iter().map(|s| String::from(*s)).collect(),
            selected: 0,
            enabled: true,
        }
    }

    /// The height the group needs.
    pub fn height(&self) -> i32 {
        self.items.len() as i32 * ROW
    }

    fn row(&self, n: usize) -> Rect {
        Rect::new(self.rect.x, self.rect.y + n as i32 * ROW, self.rect.w, ROW)
    }

    fn choose(&mut self, n: usize) -> Ev {
        if !self.enabled || n >= self.items.len() || n == self.selected {
            return Ev::None;
        }
        self.selected = n;
        Ev::Changed
    }
}

impl Widget for RadioGroup {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let color = if self.enabled { BLACK } else { OFF_TEXT };
        for (n, item) in self.items.iter().enumerate() {
            let row = self.row(n);
            let dot = Rect::new(row.x, row.y + 3, 14, 14);
            sunken(c, dot, if ui.pressed(row) { 0xD0D0D0 } else { FIELD });
            // a round button: cut the corners of the square
            for (x, y) in [(0, 0), (13, 0), (0, 13), (13, 13)] {
                c.fill(Rect::new(dot.x + x, dot.y + y, 1, 1), 0xC0C0C0);
            }
            if n == self.selected {
                c.fill(Rect::new(dot.x + 4, dot.y + 4, 6, 6), color);
            }
            c.label(row.x + 22, row.y + (ROW - 16) / 2, item, ((row.w - 22) / 8).max(0), color);
            if focused && self.enabled && n == self.selected {
                focus_ring(c, Rect::new(row.x + 18, row.y, row.w - 18, row.h));
            }
        }
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        Rect::new(self.rect.x, self.rect.y, self.rect.w, self.height()).contains(x, y)
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        match (0..self.items.len()).find(|&n| self.row(n).contains(x, y)) {
            Some(n) => self.choose(n),
            None => Ev::None,
        }
    }

    fn key(&mut self, c: char) -> Ev {
        match c {
            text::UP | text::LEFT => self.choose(self.selected.saturating_sub(1)),
            text::DOWN | text::RIGHT => self.choose(self.selected + 1),
            _ => Ev::None,
        }
    }
}
