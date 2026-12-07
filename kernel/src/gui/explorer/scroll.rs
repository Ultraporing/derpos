//! The file list's scroll bar and wheel.

use super::{Browser, ROW, browser_list, main_area};
use crate::gui::draw::{Canvas, Rect};
use crate::gui::scrollback::{self, BAR};

impl Browser {
    /// Rows in view and the furthest the list can scroll.
    fn extent(&self, list: Rect) -> (usize, usize) {
        let rows = (list.h / ROW).max(1) as usize;
        (rows, self.rows().saturating_sub(rows))
    }

    pub fn draw_bar(&self, canvas: &mut Canvas, content: Rect) {
        let list = browser_list(main_area(content));
        let (rows, limit) = self.extent(list);
        if limit > 0 {
            scrollback::draw_bar(canvas, list, self.rows(), rows, limit.saturating_sub(self.scroll));
        }
    }

    pub fn on_bar(&self, content: Rect, x: i32, y: i32) -> bool {
        let list = browser_list(main_area(content));
        self.extent(list).1 > 0 && list.contains(x, y) && x >= list.x + list.w - BAR
    }

    /// Positive: towards the start of the list.
    pub fn wheel(&mut self, rows: i32, content: Rect) {
        let limit = self.extent(browser_list(main_area(content))).1;
        self.scroll = self.scroll.saturating_add_signed(-(rows as isize)).min(limit);
    }

    /// The bar dragged to the screen row `y`.
    pub fn drag_bar(&mut self, content: Rect, y: i32) {
        let list = browser_list(main_area(content));
        let share = (y - list.y).clamp(0, list.h) as usize;
        self.scroll = self.extent(list).1 * share / list.h.max(1) as usize;
    }
}
