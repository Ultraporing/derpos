//! A spin button: a number field with arrows. Digits can be typed; Up and Down (or the arrows) change the value,
//! PageUp and PageDown by ten.

use super::{BLACK, Canvas, EDGE, Ev, FIELD, OFF_TEXT, Rect, Ui, Widget, arrow, face, pressed, rect_access, sunken};
use crate::text;
use alloc::format;
use alloc::string::String;

const ARROWS: i32 = 16;

pub struct SpinButton {
    pub rect: Rect,
    value: i64,
    pub min: i64,
    pub max: i64,
    /// The value is shown with at least this many digits (leading zeros).
    pub digits: usize,
    /// Digits typed and not yet taken over.
    typing: Option<String>,
    pub enabled: bool,
}

impl SpinButton {
    pub fn new(min: i64, max: i64, digits: usize) -> SpinButton {
        SpinButton { rect: Rect::new(0, 0, 0, 24), value: min, min, max, digits, typing: None, enabled: true }
    }

    /// The value as shown, including what is being typed.
    pub fn current(&self) -> i64 {
        match &self.typing {
            Some(t) => t.parse::<i64>().unwrap_or(self.value).clamp(self.min, self.max),
            None => self.value,
        }
    }

    pub fn is_editing(&self) -> bool {
        self.typing.is_some()
    }

    pub fn set(&mut self, value: i64) {
        self.value = value.clamp(self.min, self.max);
        self.typing = None;
    }

    fn field(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y, self.rect.w - ARROWS, self.rect.h)
    }

    fn button(&self, up: bool) -> Rect {
        let half = self.rect.h / 2;
        Rect::new(
            self.rect.x + self.rect.w - ARROWS,
            if up { self.rect.y } else { self.rect.y + half },
            ARROWS,
            if up { half } else { self.rect.h - half },
        )
    }

    fn change(&mut self, delta: i64) -> Ev {
        let now = self.current();
        self.typing = None;
        let next = (now + delta).clamp(self.min, self.max);
        let moved = next != self.value;
        self.value = next;
        if moved { Ev::Changed } else { Ev::None }
    }

    fn shown(&self) -> String {
        match &self.typing {
            Some(t) => t.clone(),
            None => format!("{:0width$}", self.value, width = self.digits),
        }
    }
}

impl Widget for SpinButton {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let field = self.field();
        sunken(c, field, if self.enabled { FIELD } else { 0xE8E8E8 });
        let text = self.shown();
        let color = if self.enabled { BLACK } else { OFF_TEXT };
        c.label(field.x + 4, field.y + (field.h - 16) / 2, &text, ((field.w - 8) / 8).max(0), color);
        if focused && self.enabled {
            let caret = field.x + 4 + text.chars().count() as i32 * 8;
            c.fill(Rect::new(caret.min(field.x + field.w - 3), field.y + 4, 1, (field.h - 8).max(1)), BLACK);
        }
        for up in [true, false] {
            let b = self.button(up);
            c.fill(b, if self.enabled && ui.pressed(b) { pressed() } else { face() });
            c.frame(b, if self.enabled { EDGE } else { 0x909090 });
            arrow(c, b.x + b.w / 2, b.y + b.h / 2, !up, color);
        }
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        if self.button(true).contains(x, y) {
            self.change(1)
        } else if self.button(false).contains(x, y) {
            self.change(-1)
        } else {
            Ev::None
        }
    }

    fn key(&mut self, c: char) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        match c {
            text::UP => self.change(1),
            text::DOWN => self.change(-1),
            text::PAGE_UP => self.change(10),
            text::PAGE_DOWN => self.change(-10),
            '0'..='9' => {
                let t = self.typing.get_or_insert_with(String::new);
                if t.len() < self.digits.max(1) + 1 {
                    t.push(c);
                }
                Ev::Changed
            }
            '\x08' => {
                if let Some(t) = &mut self.typing {
                    t.pop();
                    if t.is_empty() {
                        self.typing = None;
                    }
                    return Ev::Changed;
                }
                Ev::None
            }
            '\r' | '\n' => {
                self.blur();
                Ev::Changed
            }
            _ => Ev::None,
        }
    }

    fn blur(&mut self) {
        let now = self.current();
        self.set(now);
    }
}
