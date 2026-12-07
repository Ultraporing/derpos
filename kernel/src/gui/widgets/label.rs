//! A line of text.

use super::{BLACK, Canvas, Rect, text_in};
use alloc::string::String;

pub struct Label {
    pub rect: Rect,
    pub text: String,
    pub color: u32,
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
