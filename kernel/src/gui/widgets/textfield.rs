//! A one line text field with a cursor. Keys come from the input layer already translated by the keyboard layout,
//! so what is typed here is what the layout produces.

use super::{BLACK, Canvas, Ev, FIELD, OFF_TEXT, Rect, Ui, Widget, printable, rect_access, sunken};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

/// The most characters a field takes (keeps a held key from filling memory).
const LIMIT: usize = 200;

pub struct TextField {
    pub rect: Rect,
    chars: Vec<char>,
    cursor: usize,
    /// The first character shown.
    scroll: usize,
    /// Grey text shown while the field is empty.
    pub placeholder: String,
    pub enabled: bool,
}

impl TextField {
    pub fn new(placeholder: &str) -> TextField {
        TextField {
            rect: Rect::new(0, 0, 0, 24),
            chars: Vec::new(),
            cursor: 0,
            scroll: 0,
            placeholder: String::from(placeholder),
            enabled: true,
        }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.scroll = 0;
    }

    fn columns(&self) -> i32 {
        ((self.rect.w - 8) / 8).max(1)
    }

    /// Scrolls so that the cursor is inside the field.
    fn follow(&mut self) {
        self.scroll = self.scroll.min(self.cursor);
        while self.cursor > self.scroll && self.width(self.scroll, self.cursor) >= self.columns() {
            self.scroll += 1;
        }
    }

    /// The columns of the characters `from..to`.
    fn width(&self, from: usize, to: usize) -> i32 {
        self.chars.get(from..to.min(self.chars.len())).map_or(0, |s| s.iter().map(|&c| text::cells(c) as i32).sum())
    }

    fn insert(&mut self, c: char) -> Ev {
        if !printable(c) || self.chars.len() >= LIMIT || (self.cursor == 0 && text::cells(c) == 0) {
            return Ev::None;
        }
        self.chars.insert(self.cursor.min(self.chars.len()), c);
        self.cursor += 1;
        self.follow();
        Ev::Changed
    }

    fn backspace(&mut self) -> Ev {
        if self.cursor == 0 {
            return Ev::None;
        }
        // a letter goes together with the combining marks after it
        while self.cursor > 0 {
            self.cursor -= 1;
            let c = self.chars.remove(self.cursor.min(self.chars.len().saturating_sub(1)));
            if text::cells(c) > 0 {
                break;
            }
        }
        self.follow();
        Ev::Changed
    }

    fn delete(&mut self) -> Ev {
        if self.cursor >= self.chars.len() {
            return Ev::None;
        }
        self.chars.remove(self.cursor);
        Ev::Changed
    }
}

impl Widget for TextField {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, _ui: &Ui, focused: bool) {
        let r = self.rect;
        sunken(c, r, if self.enabled { FIELD } else { 0xE8E8E8 });
        let (x, y) = (r.x + 4, r.y + (r.h - 16) / 2);
        if self.chars.is_empty() {
            c.label(x, y, &self.placeholder, self.columns(), OFF_TEXT);
        } else {
            let shown = self.chars.get(self.scroll..).unwrap_or(&[]);
            c.text(x, y, shown.iter().copied(), self.columns(), if self.enabled { BLACK } else { OFF_TEXT });
        }
        if focused && self.enabled {
            let caret = x + self.width(self.scroll, self.cursor) * 8;
            c.fill(Rect::new(caret, r.y + 4, 1, (r.h - 8).max(1)), BLACK);
        }
    }

    fn press(&mut self, x: i32, _y: i32) -> Ev {
        // put the cursor at the clicked character
        let mut column = 0;
        let mut at = self.scroll;
        while let Some(&c) = self.chars.get(at) {
            let next = column + text::cells(c) as i32 * 8;
            if self.rect.x + 4 + (column + next) / 2 > x {
                break;
            }
            column = next;
            at += 1;
        }
        self.cursor = at;
        Ev::None
    }

    fn key(&mut self, c: char) -> Ev {
        match c {
            '\x08' => self.backspace(),
            text::DELETE => self.delete(),
            text::LEFT => {
                self.cursor = self.cursor.saturating_sub(1);
                self.follow();
                Ev::None
            }
            text::RIGHT => {
                self.cursor = (self.cursor + 1).min(self.chars.len());
                self.follow();
                Ev::None
            }
            text::HOME => {
                self.cursor = 0;
                self.follow();
                Ev::None
            }
            text::END => {
                self.cursor = self.chars.len();
                self.follow();
                Ev::None
            }
            '\r' | '\n' => Ev::Activated,
            c => self.insert(c),
        }
    }
}
