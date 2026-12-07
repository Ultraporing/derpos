//! A line of text.

use super::{BLACK, Canvas, Rect, text_in};
use alloc::string::String;

pub struct Label {
    pub rect: Rect,
    pub text: String,
    pub color: u32,
}

/// Text enlarged `scale` times (every pixel of the font becomes a square): the big clock. Returns the width in
/// pixels.
pub fn big_text(c: &mut Canvas, x: i32, y: i32, s: &str, scale: i32, color: u32) -> i32 {
    let mut column = 0;
    for ch in s.chars() {
        let g = crate::text::glyph(ch);
        for row in 0..16 {
            for dx in 0..g.width() {
                if g.pixel(dx, row) {
                    c.fill(
                        Rect::new(x + (column * 8 + dx as i32) * scale, y + row as i32 * scale, scale, scale),
                        color,
                    );
                }
            }
        }
        column += g.cells as i32;
    }
    column * 8 * scale
}

impl Label {
    pub fn new(text: &str) -> Label {
        Label { rect: Rect::new(0, 0, 0, 16), text: String::from(text), color: BLACK }
    }

    pub fn set(&mut self, text: &str) {
        if self.text != text {
            self.text = String::from(text);
        }
    }

    pub fn draw(&self, c: &mut Canvas) {
        text_in(c, self.rect, 0, &self.text, self.color);
    }
}
