//! Scrolling a terminal window back: scroll bar, wheel, Page Up and Page Down.

use super::draw::{Canvas, Rect};
use super::{App, Desktop};
use crate::text;

pub const BAR: i32 = 12;

/// The thumb of a bar in `track` for `rows` visible of `total`, `back` rows above the end.
fn thumb(track: Rect, total: usize, rows: usize, back: usize) -> Rect {
    let (total, rows) = (total.max(1) as i64, rows as i64);
    let h = (track.h as i64 * rows / total).clamp(16.min(track.h as i64), track.h as i64);
    let range = (total - rows).max(1);
    let top = (track.h as i64 - h) * (range - (back as i64).min(range)) / range;
    Rect::new(track.x + 2, track.y + top as i32, track.w - 4, h as i32)
}

pub fn draw_bar(canvas: &mut Canvas, area: Rect, total: usize, rows: usize, back: usize) {
    let track = Rect::new(area.x + area.w - BAR, area.y, BAR, area.h);
    canvas.fill(track, 0x303030);
    canvas.fill(thumb(track, total, rows, back), 0x909090);
}

impl Desktop<'_> {
    /// The terminal on top and its content area.
    fn top_terminal(&self) -> Option<(usize, Rect)> {
        let window = self.windows.last()?;
        match window.app {
            App::Terminal(n) => Some((n, window.content())),
            _ => None,
        }
    }

    pub(super) fn wheel(&mut self, steps: i32) {
        let Some(window) = self.windows.last() else { return };
        let (app, content) = (window.app, window.content());
        if !content.contains(self.x, self.y) {
            return;
        }
        match app {
            App::Terminal(n) => self.terms[n].terminal.scroll(steps.saturating_mul(3), content),
            App::Files => self.browser.wheel(steps.saturating_mul(3), content),
            _ => {}
        }
    }

    /// Page Up and Page Down scroll; any other key goes back to the end. True if the key was used.
    pub(super) fn scroll_key(&mut self, c: char) -> bool {
        let Some((n, content)) = self.top_terminal() else { return false };
        let page = ((content.h - 4) / 16 - 1).max(1);
        match c {
            text::PAGE_UP => self.terms[n].terminal.scroll(page, content),
            text::PAGE_DOWN => self.terms[n].terminal.scroll(-page, content),
            _ => {
                self.terms[n].terminal.back = 0;
                return false;
            }
        }
        true
    }

    /// The pointer on the scroll bar (pressed or dragged): that place becomes the view.
    pub(super) fn drag_bar(&mut self, pressed: bool) -> bool {
        if let Some(window) = self.windows.last().filter(|w| w.app == App::Files) {
            let content = window.content();
            if self.scrolling {
                self.browser.drag_bar(content, self.y);
            }
            return self.scrolling;
        }
        let Some((n, content)) = self.top_terminal() else { return false };
        let on_bar = content.contains(self.x, self.y) && self.x >= content.x + content.w - BAR;
        if pressed {
            self.scrolling = on_bar;
        }
        if self.scrolling {
            let share = (self.y - content.y).clamp(0, content.h) as i64;
            self.terms[n].terminal.scroll_to(share, content.h.max(1) as i64, content);
        }
        self.scrolling
    }
}
