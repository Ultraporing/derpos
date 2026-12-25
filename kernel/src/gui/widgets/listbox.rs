//! A list box: rows of text with an optional right column, one selected row, the shared scroll bar. The bar's
//! arrows, track and thumb, the mouse wheel, and Up, Down, PageUp, PageDown, Home and End scroll.

use super::scrollbar::WIDTH as BAR;
use super::{
    BLACK, Canvas, Ev, FIELD, OFF_TEXT, ROW, Rect, Scrollbar, Ui, View, Widget, focus_ring, pressed, selected,
};
use super::{rect_access, sunken, theme};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Item {
    pub text: String,
    /// Shown right aligned (an offset, a time).
    pub extra: String,
    /// A row that is not enabled is shown grey and cannot be chosen.
    pub enabled: bool,
}

impl Item {
    pub fn new(text: &str) -> Item {
        Item { text: String::from(text), extra: String::new(), enabled: true }
    }

    pub fn with_extra(text: &str, extra: &str) -> Item {
        Item { text: String::from(text), extra: String::from(extra), enabled: true }
    }
}

pub struct ListBox {
    pub rect: Rect,
    pub items: Vec<Item>,
    pub selected: Option<usize>,
    /// The first row shown.
    pub top: usize,
    pub enabled: bool,
    bar: Scrollbar,
}

impl ListBox {
    pub fn new() -> ListBox {
        ListBox {
            rect: Rect::new(0, 0, 0, 0),
            items: Vec::new(),
            selected: None,
            top: 0,
            enabled: true,
            bar: Scrollbar::new(),
        }
    }

    pub fn from_text(items: &[&str]) -> ListBox {
        let mut list = ListBox::new();
        list.items = items.iter().map(|s| Item::new(s)).collect();
        list
    }

    /// Replaces the rows; the choice and the scroll position are kept where they still fit.
    pub fn set_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.selected = self.selected.filter(|&n| n < self.items.len());
        self.top = self.top.min(self.items.len().saturating_sub(self.rows()));
    }

    pub fn rows(&self) -> usize {
        ((self.rect.h - 2) / ROW).max(1) as usize
    }

    fn has_bar(&self) -> bool {
        self.items.len() > self.rows()
    }

    fn body(&self) -> Rect {
        let bar = if self.has_bar() { BAR } else { 0 };
        Rect::new(self.rect.x + 1, self.rect.y + 1, (self.rect.w - 2 - bar).max(0), self.rect.h - 2)
    }

    fn bar(&self) -> Rect {
        Rect::new(self.rect.x + self.rect.w - 1 - BAR, self.rect.y + 1, BAR, self.rect.h - 2)
    }

    fn view(&self) -> View {
        View::new(self.items.len(), self.rows(), self.top)
    }

    fn max_top(&self) -> usize {
        self.items.len().saturating_sub(self.rows())
    }

    fn scroll_to(&mut self, top: usize) {
        self.top = top.min(self.max_top());
    }

    fn show(&mut self, n: usize) {
        if n < self.top {
            self.top = n;
        } else if n >= self.top + self.rows() {
            self.top = n + 1 - self.rows();
        }
    }

    /// Chooses row `n` if it exists and is enabled.
    pub fn select(&mut self, n: usize) -> Ev {
        if !self.enabled || !self.items.get(n).is_some_and(|i| i.enabled) {
            return Ev::None;
        }
        self.show(n);
        if self.selected == Some(n) {
            return Ev::None;
        }
        self.selected = Some(n);
        Ev::Changed
    }

    /// The row under a point (not in the scroll bar, and a row that exists).
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        let body = self.body();
        if !body.contains(x, y) {
            return None;
        }
        let n = self.top + ((y - body.y) / ROW).max(0) as usize;
        (n < self.items.len()).then_some(n)
    }

    /// Moves the choice by `delta` rows to the next enabled one.
    fn step(&mut self, delta: isize) -> Ev {
        let from = self.selected.map_or(if delta > 0 { -1 } else { self.items.len() as isize }, |n| n as isize);
        let mut at = from + delta.signum();
        let mut left = delta.unsigned_abs();
        let mut last = None;
        while at >= 0 && (at as usize) < self.items.len() && left > 0 {
            if self.items.get(at as usize).is_some_and(|i| i.enabled) {
                last = Some(at as usize);
                left -= 1;
            }
            at += delta.signum();
        }
        last.map_or(Ev::None, |n| self.select(n))
    }
}

impl Widget for ListBox {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        sunken(c, self.rect, if self.enabled { FIELD } else { 0xE8E8E8 });
        let body = self.body();
        for (row, (n, item)) in self.items.iter().enumerate().skip(self.top).take(self.rows()).enumerate() {
            let r = Rect::new(body.x, body.y + row as i32 * ROW, body.w, ROW);
            let chosen = self.selected == Some(n);
            let hover = self.enabled && item.enabled && ui.hover(r);
            if chosen {
                c.fill(r, if focused { selected() } else { pressed() });
            } else if hover {
                c.fill(r, theme::palette().row_hover);
            }
            let color = match (item.enabled && self.enabled, chosen && focused) {
                (false, _) => OFF_TEXT,
                (_, true) => 0xFFFFFF,
                _ => BLACK,
            };
            let extra_cols = text::columns(&item.extra) as i32;
            let room = ((r.w - 8) / 8 - if extra_cols > 0 { extra_cols + 1 } else { 0 }).max(0);
            c.label(r.x + 4, r.y + (ROW - 16) / 2, &item.text, room, color);
            if extra_cols > 0 {
                c.label(r.x + r.w - 4 - extra_cols * 8, r.y + (ROW - 16) / 2, &item.extra, extra_cols, color);
            }
        }
        if self.has_bar() {
            self.bar.draw(c, self.bar(), self.view(), ui.pointer);
        }
        if focused && self.enabled {
            focus_ring(c, self.rect);
        }
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        if self.has_bar() && self.bar().contains(x, y) {
            if let Some(top) = self.bar.press(self.bar(), self.view(), x, y) {
                self.scroll_to(top);
            }
            return Ev::None;
        }
        match self.row_at(x, y) {
            Some(n) => self.select(n),
            None => Ev::None,
        }
    }

    fn drag(&mut self, _x: i32, y: i32) {
        if let Some(top) = self.bar.drag(self.bar(), self.view(), y) {
            self.scroll_to(top);
        }
    }

    fn release(&mut self) {
        self.bar.release();
    }

    fn wheel(&mut self, steps: i32) -> bool {
        let top = self.view().wheel(steps);
        let moved = self.enabled && self.has_bar() && top != self.top;
        if moved {
            self.top = top;
        }
        moved
    }

    fn key(&mut self, c: char) -> Ev {
        let page = self.rows() as isize;
        match c {
            text::UP => self.step(-1),
            text::DOWN => self.step(1),
            text::PAGE_UP => self.step(-page),
            text::PAGE_DOWN => self.step(page),
            text::HOME => self.step(-(self.items.len() as isize)),
            text::END => self.step(self.items.len() as isize),
            '\r' | '\n' if self.selected.is_some() => Ev::Activated,
            _ => Ev::None,
        }
    }
}
