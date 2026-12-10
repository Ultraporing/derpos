//! The file list's scroll bar and wheel (the places sidebar has its own in `places.rs`).

use super::places::SIDEBAR;
use super::{Browser, ROW, browser_list, main_area};
use crate::gui::draw::{Canvas, Rect};
use crate::gui::widgets::{Scrollbar, View};

impl Browser {
    /// The list's area and what shows of it.
    pub(in crate::gui) fn list_view(&self, content: Rect) -> (Rect, View) {
        let list = browser_list(main_area(content));
        (list, View::new(self.rows(), (list.h / ROW).max(1) as usize, self.scroll))
    }

    fn side(content: Rect) -> Rect {
        Rect::new(content.x, content.y, SIDEBAR, content.h)
    }

    pub fn draw_bar(&self, canvas: &mut Canvas, content: Rect, pointer: (i32, i32)) {
        let (list, view) = self.list_view(content);
        if view.scrollable() {
            self.bar.draw(canvas, Scrollbar::window_edge(list), view, pointer);
        }
    }

    /// A press on a scroll bar of the explorer (the list's or the places'): true if it hit one.
    pub fn press_bar(&mut self, content: Rect, x: i32, y: i32) -> bool {
        if self.places.press_bar(Self::side(content), x, y) {
            return true;
        }
        let (list, view) = self.list_view(content);
        match self.bar.press(Scrollbar::window_edge(list), view, x, y) {
            Some(top) => {
                self.scroll = top;
                true
            }
            None => false,
        }
    }

    /// The pointer moved with a thumb held.
    pub fn drag_bar(&mut self, content: Rect, y: i32) -> bool {
        let places = self.places.drag_bar(Self::side(content), y);
        let (list, view) = self.list_view(content);
        let Some(top) = self.bar.drag(Scrollbar::window_edge(list), view, y) else { return places };
        self.scroll = top;
        true
    }

    pub fn release_bar(&mut self) {
        self.bar.release();
        self.places.release_bar();
    }

    /// Wheel steps at (`x`, `y`): positive towards the start of the list under the pointer.
    pub fn wheel(&mut self, steps: i32, content: Rect, x: i32, y: i32) {
        let side = Self::side(content);
        if side.contains(x, y) {
            self.places.wheel(side, steps);
        } else {
            self.scroll = self.list_view(content).1.wheel(steps);
        }
    }
}
