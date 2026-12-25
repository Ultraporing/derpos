//! A drop-down list (combo box): the chosen entry in a field; a click or Enter opens a list below it.

use super::{
    BLACK, Canvas, EDGE, Ev, FIELD, OFF_FACE, OFF_TEXT, ROW, Rect, Ui, Widget, arrow, face, focus_ring, hover,
};
use super::{ListBox, is_activate, rect_access, sunken, text_in};
use crate::text;
use alloc::string::String;

const BUTTON: i32 = 18;

pub struct Dropdown {
    pub rect: Rect,
    pub selected: usize,
    pub enabled: bool,
    /// Rows of the open list that show without scrolling.
    pub max_rows: usize,
    open: bool,
    list: ListBox,
}

impl Dropdown {
    pub fn new(items: &[String]) -> Dropdown {
        let mut d = Dropdown {
            rect: Rect::new(0, 0, 0, 24),
            selected: 0,
            enabled: true,
            max_rows: 8,
            open: false,
            list: ListBox::new(),
        };
        d.set_items(items);
        d
    }

    pub fn set_items(&mut self, items: &[String]) {
        self.list.items = items.iter().map(|s| super::Item::new(s)).collect();
        self.selected = self.selected.min(items.len().saturating_sub(1));
    }

    /// The text of the chosen entry.
    pub fn text(&self) -> &str {
        self.list.items.get(self.selected).map_or("", |i| i.text.as_str())
    }

    fn popup(&self) -> Rect {
        let rows = self.list.items.len().clamp(1, self.max_rows.max(1)) as i32;
        Rect::new(self.rect.x, self.rect.y + self.rect.h, self.rect.w, rows * ROW + 2)
    }

    fn open_list(&mut self) {
        self.open = true;
        self.list.rect = self.popup();
        self.list.selected = Some(self.selected);
        self.list.top = 0;
        self.list.select(self.selected);
    }

    fn commit(&mut self) -> Ev {
        self.open = false;
        match self.list.selected {
            Some(n) if n != self.selected && n < self.list.items.len() => {
                self.selected = n;
                Ev::Changed
            }
            _ => Ev::None,
        }
    }

    /// Chooses an entry without opening the list (Up and Down on a closed drop-down).
    fn move_by(&mut self, delta: isize) -> Ev {
        let n = (self.selected as isize + delta).clamp(0, self.list.items.len() as isize - 1);
        if self.list.items.is_empty() || n as usize == self.selected {
            return Ev::None;
        }
        self.selected = n as usize;
        Ev::Changed
    }
}

impl Widget for Dropdown {
    rect_access!();

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool) {
        let r = self.rect;
        sunken(c, r, if self.enabled { FIELD } else { 0xE8E8E8 });
        let button = Rect::new(r.x + r.w - BUTTON - 1, r.y + 1, BUTTON, r.h - 2);
        let face = match (self.enabled, self.open || ui.hover(r)) {
            (false, _) => OFF_FACE,
            (_, true) => hover(),
            _ => face(),
        };
        c.fill(button, face);
        c.frame(button, if self.enabled { EDGE } else { 0x909090 });
        arrow(c, button.x + BUTTON / 2, button.y + button.h / 2, true, if self.enabled { BLACK } else { OFF_TEXT });
        let field = Rect::new(r.x, r.y, r.w - BUTTON - 1, r.h);
        text_in(c, field, 4, self.text(), if self.enabled { BLACK } else { OFF_TEXT });
        if focused && self.enabled {
            focus_ring(c, field);
        }
    }

    fn draw_popup(&self, c: &mut Canvas, ui: &Ui) {
        if self.open {
            c.fill(Rect::new(self.list.rect.x + 3, self.list.rect.y + 3, self.list.rect.w, self.list.rect.h), 0x606060);
            self.list.draw(c, ui, true);
        }
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        self.rect.contains(x, y) || (self.open && self.popup().contains(x, y))
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn press(&mut self, x: i32, y: i32) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        if self.open {
            if self.popup().contains(x, y) {
                // a click on a row chooses it; the scroll bar keeps the list open
                return match self.list.row_at(x, y) {
                    Some(n) => {
                        self.list.select(n);
                        self.commit()
                    }
                    None => {
                        self.list.press(x, y);
                        Ev::None
                    }
                };
            }
            self.open = false;
            return Ev::None;
        }
        self.open_list();
        Ev::None
    }

    fn key(&mut self, c: char) -> Ev {
        if !self.enabled {
            return Ev::None;
        }
        if !self.open {
            return match c {
                text::UP => self.move_by(-1),
                text::DOWN => self.move_by(1),
                c if is_activate(c) => {
                    self.open_list();
                    Ev::None
                }
                _ => Ev::None,
            };
        }
        match c {
            '\x1b' => {
                self.open = false;
                Ev::None
            }
            c if is_activate(c) => self.commit(),
            c => {
                self.list.key(c);
                Ev::None
            }
        }
    }

    fn drag(&mut self, x: i32, y: i32) {
        if self.open {
            self.list.drag(x, y);
        }
    }

    fn release(&mut self) {
        self.list.release();
    }

    fn wheel(&mut self, steps: i32) -> bool {
        self.open && self.list.wheel(steps)
    }

    fn blur(&mut self) {
        self.open = false;
        self.list.release();
    }
}
