//! The scroll bar every scrolling window shares: a dark track, a small arrow button at each end and a lighter
//! thumb as long as the visible part of the content. A window only says how long the content is, how much of it
//! shows and where the view starts (`View`); the bar finds out what was hit and answers with the new start.
//!
//! * a press on an arrow moves one row, a press on the track in front of or behind the thumb moves a page,
//! * a press on the thumb grabs it, `drag` then carries the view with the pointer until `release`,
//! * `View::wheel` turns mouse wheel steps into a new start.
//!
//! Nothing here divides by zero or indexes: a bar that is too short draws less. Lengths are rows (or lines).

use super::{Canvas, Rect, arrow};

/// Width of the bar.
pub const WIDTH: i32 = 12;
/// Rows a wheel step moves.
pub const WHEEL_ROWS: i32 = 3;
/// The window's resize grip in its lower right corner (`window::Window::grip`).
const GRIP: i32 = 14;
const MIN_THUMB: i32 = 16;
const TRACK: u32 = 0x303030;
const BUTTON: u32 = 0x484848;
const BUTTON_HOT: u32 = 0x666666;
const THUMB: u32 = 0x909090;
const THUMB_HOT: u32 = 0xA8A8A8;
const THUMB_GRABBED: u32 = 0xC0C0C0;
const GLYPH: u32 = 0xD8D8D8;
const GLYPH_OFF: u32 = 0x707070;

/// What the window shows: `total` rows of content, `visible` rows fit, the view starts at row `offset`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct View {
    pub total: usize,
    pub visible: usize,
    pub offset: usize,
}

impl View {
    pub fn new(total: usize, visible: usize, offset: usize) -> View {
        View { total, visible, offset }
    }

    /// The furthest the view can start.
    pub fn limit(&self) -> usize {
        self.total.saturating_sub(self.visible)
    }

    /// Does the content not fit (is there anything to scroll)?
    pub fn scrollable(&self) -> bool {
        self.limit() > 0
    }

    /// The start `offset`, kept inside the content.
    pub fn at(&self) -> usize {
        self.offset.min(self.limit())
    }

    /// The start after `steps` wheel steps (positive: towards the start of the content).
    pub fn wheel(&self, steps: i32) -> usize {
        let rows = i64::from(steps) * i64::from(WHEEL_ROWS);
        (self.at() as i64 - rows).clamp(0, self.limit() as i64) as usize
    }

    fn page(&self) -> usize {
        self.visible.saturating_sub(1).max(1)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Scrollbar {
    /// Pixels between the top of the thumb and the point where it was grabbed.
    grab: Option<i32>,
}

impl Scrollbar {
    pub const fn new() -> Scrollbar {
        Scrollbar { grab: None }
    }

    /// The rectangle of a bar at the right edge of `area`.
    pub fn at_right(area: Rect) -> Rect {
        Rect::new(area.x + area.w - WIDTH, area.y, WIDTH, area.h)
    }

    /// The bar of a list that ends at the lower right corner of a window: it stops above the corner, where the
    /// grip that resizes the window sits.
    pub fn window_edge(area: Rect) -> Rect {
        Rect::new(area.x + area.w - WIDTH, area.y, WIDTH, (area.h - GRIP).max(0))
    }

    pub fn dragging(&self) -> bool {
        self.grab.is_some()
    }

    pub fn release(&mut self) {
        self.grab = None;
    }

    /// Height of an arrow button.
    fn end(bar: Rect) -> i32 {
        WIDTH.min(bar.h / 2).max(0)
    }

    /// Top and height of the thumb in pixels from the start of the track (between the buttons).
    fn thumb(bar: Rect, view: View) -> (i32, i32) {
        let track = i64::from((bar.h - 2 * Self::end(bar)).max(0));
        let (total, visible) = (view.total.max(1) as i64, view.visible as i64);
        let height = (track * visible / total).clamp(i64::from(MIN_THUMB).min(track), track);
        let limit = view.limit() as i64;
        let top = if limit == 0 { 0 } else { (track - height) * view.at() as i64 / limit };
        (top as i32, height as i32)
    }

    pub fn draw(&self, c: &mut Canvas, bar: Rect, view: View, pointer: (i32, i32)) {
        if bar.w < 4 || bar.h < 4 {
            return;
        }
        c.fill(bar, TRACK);
        let on = view.scrollable();
        let end = Self::end(bar);
        for (y, down) in [(bar.y, false), (bar.y + bar.h - end, true)] {
            let b = Rect::new(bar.x, y, bar.w, end);
            let hot = on && b.contains(pointer.0, pointer.1);
            c.fill(Rect::new(b.x + 1, b.y + 1, b.w - 2, b.h - 2), if hot { BUTTON_HOT } else { BUTTON });
            arrow(c, b.x + b.w / 2, b.y + b.h / 2, down, if on { GLYPH } else { GLYPH_OFF });
        }
        if on {
            let (top, height) = Self::thumb(bar, view);
            let r = Rect::new(bar.x + 2, bar.y + end + top, bar.w - 4, height);
            let color = if self.grab.is_some() {
                THUMB_GRABBED
            } else if r.contains(pointer.0, pointer.1) {
                THUMB_HOT
            } else {
                THUMB
            };
            c.fill(r, color);
        }
    }

    /// A press at (`x`, `y`). None: the bar is not there (content fits, or the point is outside): the window
    /// handles the click itself. Some: the new start of the view (the thumb may have been grabbed).
    pub fn press(&mut self, bar: Rect, view: View, x: i32, y: i32) -> Option<usize> {
        if !view.scrollable() || !bar.contains(x, y) {
            return None;
        }
        let (at, limit, end) = (view.at(), view.limit(), Self::end(bar));
        let rel = y - bar.y;
        if rel < end {
            return Some(at.saturating_sub(1));
        }
        if rel >= bar.h - end {
            return Some((at + 1).min(limit));
        }
        let (top, height) = Self::thumb(bar, view);
        let on_track = rel - end;
        if on_track < top {
            Some(at.saturating_sub(view.page()))
        } else if on_track >= top + height {
            Some((at + view.page()).min(limit))
        } else {
            self.grab = Some(on_track - top);
            Some(at)
        }
    }

    /// The pointer moved to row `y` of the screen while the thumb is grabbed: the new start of the view.
    pub fn drag(&self, bar: Rect, view: View, y: i32) -> Option<usize> {
        let grab = self.grab?;
        let (now, height) = Self::thumb(bar, view);
        let travel = i64::from((bar.h - 2 * Self::end(bar)).max(0) - height);
        if travel <= 0 {
            return Some(view.at());
        }
        let top = i64::from(y - bar.y - Self::end(bar) - grab).clamp(0, travel);
        if top == i64::from(now) {
            return Some(view.at()); // the thumb has not moved a pixel: the view stays (no rounding jump)
        }
        let limit = view.limit() as i64;
        Some(((top * limit + travel / 2) / travel) as usize)
    }
}
