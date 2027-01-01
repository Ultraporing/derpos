//! Resizing windows at their four edges and corners: what is under the pointer, the frame while an edge is dragged
//! and which double-arrow pointer shows the direction.

use super::draw::Rect;
use super::explorer;
use super::viewer::Viewer;
use super::widgets::BAR_WIDTH;
use super::window::Window;
use super::{App, Desktop, TASKBAR, TITLE, native_menu, trace};

/// How far the grab zone of an edge reaches outside and inside the frame.
const OUTSIDE: i32 = 3;
const INSIDE: i32 = 2; // the border only: no pixel of the content
/// Length of a corner along its edges.
const CORNER: i32 = 12;
/// How much of the title bar stays reachable sideways, as when the window is moved.
pub(super) const REACHABLE: i32 = 60;
/// The smallest a window can be dragged to (less if it already is smaller).
const MIN_SIZE: (i32, i32) = (300, 180);
/// Settings has pages of a fixed layout: it grows, but does not shrink below the size it opens with.
pub(super) const SETTINGS_SIZE: (i32, i32) = (760, 540);

/// The sides of a window that a drag moves.
#[derive(Clone, Copy)]
pub(super) struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

/// A drag of an edge or corner.
pub(super) struct Sizing {
    app: App,
    edges: Edges,
    /// The frame and the pointer when the button went down.
    frame: Rect,
    from: (i32, i32),
}

/// The pointer's picture.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Pointer {
    #[default]
    Arrow,
    /// Left and right.
    Horizontal,
    /// Up and down.
    Vertical,
    /// Top left and bottom right.
    Falling,
    /// Bottom left and top right.
    Rising,
    /// Over text: the terminal and the editor.
    Text,
}

impl Pointer {
    fn name(self) -> &'static str {
        match self {
            Pointer::Arrow => "arrow",
            Pointer::Horizontal => "size-we",
            Pointer::Vertical => "size-ns",
            Pointer::Falling => "size-nwse",
            Pointer::Rising => "size-nesw",
            Pointer::Text => "text",
        }
    }
}

impl Edges {
    fn pointer(self) -> Pointer {
        match (self.left || self.right, self.top || self.bottom) {
            (true, false) => Pointer::Horizontal,
            (false, _) => Pointer::Vertical,
            _ if self.left == self.top => Pointer::Falling,
            _ => Pointer::Rising,
        }
    }
}

impl Window {
    /// The edges that a press at (x, y) would drag. A maximised window and one of a fixed size have none.
    pub(super) fn edges_at(&self, x: i32, y: i32) -> Option<Edges> {
        let f = self.frame;
        let around = Rect::new(f.x - OUTSIDE, f.y - OUTSIDE, f.w + 2 * OUTSIDE, f.h + 2 * OUTSIDE);
        if !self.sizable() || self.restore.is_some() || !around.contains(x, y) {
            return None;
        }
        if self.grip().is_some_and(|g| g.contains(x, y)) {
            return Some(Edges { left: false, right: true, top: false, bottom: true });
        }
        let mut e = Edges {
            left: x < f.x + INSIDE,
            right: x >= f.x + f.w - INSIDE,
            top: y < f.y + INSIDE,
            bottom: y >= f.y + f.h - INSIDE,
        };
        let (side, level) = (e.left || e.right, e.top || e.bottom);
        if side {
            e.top |= y < f.y + CORNER;
            e.bottom |= y >= f.y + f.h - CORNER;
        }
        if level {
            e.left |= x < f.x + CORNER;
            e.right |= x >= f.x + f.w - CORNER;
        }
        (side || level).then_some(e)
    }

    /// Is (x, y) on one of the title bar's buttons? They go before the edges.
    fn on_button(&self, x: i32, y: i32) -> bool {
        self.close_button().contains(x, y)
            || self.minimise_button().contains(x, y)
            || self.maximise_button().is_some_and(|b| b.contains(x, y))
    }

    fn smallest(&self) -> (i32, i32) {
        if let Some((min, _)) = self.limits() {
            return (min.0.max(120), min.1.max(60));
        }
        match self.app {
            App::Settings => SETTINGS_SIZE,
            App::Files => (explorer::min_width(), MIN_SIZE.1),
            App::Viewer => (viewer_min_width(), MIN_SIZE.1),
            _ => MIN_SIZE,
        }
    }
}

/// The narrowest editor window whose bar fits in the current language.
fn viewer_min_width() -> i32 {
    let area = Rect::new(0, 0, 0, 0);
    let ([.., ask], [.., bar]) = (Viewer::question(area), Viewer::bar_buttons(area));
    ((ask.x + ask.w).max(bar.x + bar.w) + 8).max(MIN_SIZE.0)
}

impl Sizing {
    /// The frame with the pointer at `to`, on a screen of `screen` (without the taskbar).
    fn frame(&self, to: (i32, i32), smallest: (i32, i32), screen: (i32, i32)) -> Rect {
        let (old, e) = (self.frame, self.edges);
        let (dx, dy) = (to.0 - self.from.0, to.1 - self.from.1);
        let (min_w, min_h) = (smallest.0.min(screen.0).min(old.w), smallest.1.min(screen.1).min(old.h));
        let (mut left, mut top, mut right, mut bottom) = (old.x, old.y, old.x + old.w, old.y + old.h);
        // an edge stays on the screen, unless the window was dragged off it before; the title bar stays within
        // reach as when the window is moved
        if e.left {
            let most = (right - min_w).min((screen.0 - REACHABLE).max(old.x));
            left = (left + dx).clamp(old.x.min(0), most);
        }
        if e.right {
            let least = (left + min_w).max(REACHABLE.min(old.x + old.w));
            right = (right + dx).clamp(least, (old.x + old.w).max(screen.0));
        }
        if e.top {
            let most = (bottom - min_h).min((screen.1 - TITLE).max(old.y));
            top = (top + dy).clamp(old.y.min(0), most);
        }
        if e.bottom {
            bottom = (bottom + dy).clamp(top + min_h, (old.y + old.h).max(screen.1));
        }
        Rect::new(left, top, right - left, bottom - top)
    }
}

impl Desktop<'_> {
    /// The top window at (x, y), the grab zone around its frame included.
    pub(super) fn window_at(&self, x: i32, y: i32) -> Option<usize> {
        self.windows.iter().rposition(|w| w.frame.contains(x, y) || w.edges_at(x, y).is_some())
    }

    /// The drag that a press at the pointer starts on `window`, if it is on an edge.
    pub(super) fn sizing_at(&self, window: &Window) -> Option<Sizing> {
        // a program that holds the pointer keeps it: no edge takes a click from it
        if matches!(self.grip, Some((_, true))) {
            return None;
        }
        let (x, y) = (self.x, self.y);
        let edges = window.edges_at(x, y).filter(|_| !window.on_button(x, y))?;
        Some(Sizing { app: window.app, edges, frame: window.frame, from: (x, y) })
    }

    /// While an edge is held its window follows the pointer.
    pub(super) fn drag_edge(&mut self) {
        let screen = (self.canvas.width, self.canvas.height - TASKBAR);
        let to = (self.x, self.y);
        let Some(sizing) = &self.sizing else { return };
        if let Some(window) = self.windows.iter_mut().find(|w| w.app == sizing.app && w.restore.is_none()) {
            let frame = sizing.frame(to, window.smallest(), screen);
            window.frame = window.cut(frame, sizing.edges.left, sizing.edges.top);
        }
    }

    /// The button went up: a program hears of its new size now, not at every step of the drag.
    pub(super) fn end_sizing(&mut self) {
        let Some(sizing) = self.sizing.take() else { return };
        // a program may have minimised its window while the edge was held
        if let Some(window) = self.windows.iter().chain(&self.hidden).find(|w| w.app == sizing.app) {
            window.resized();
            let f = window.frame;
            trace::line(&alloc::format!("gui: window sized {}x{} at {},{}", f.w, f.h, f.x, f.y));
        }
    }

    /// A double arrow while an edge is dragged or under the pointer, a text cursor over text, else the arrow.
    fn pointer_picture(&self) -> Pointer {
        if let Some(sizing) = &self.sizing {
            return sizing.edges.pointer();
        }
        let covered = self.login.is_some()
            || self.notice.is_some()
            || self.start.open
            || self.browser.menu_open()
            || native_menu::shown().is_some();
        if covered || self.buttons & 1 != 0 || self.y >= self.canvas.height - TASKBAR {
            return Pointer::Arrow;
        }
        let window = self.window_at(self.x, self.y).map(|i| &self.windows[i]);
        let Some(window) = window else { return Pointer::Arrow };
        if let Some(sizing) = self.sizing_at(window) {
            return sizing.edges.pointer();
        }
        let content = window.content();
        let text = match window.app {
            App::Terminal(_) => Some(Rect::new(content.x, content.y, content.w - BAR_WIDTH, content.h)),
            App::Viewer => Some(Viewer::text_area(content)),
            _ => None,
        };
        if text.is_some_and(|area| area.contains(self.x, self.y)) { Pointer::Text } else { Pointer::Arrow }
    }

    pub(super) fn draw_pointer(&mut self) {
        let picture = self.pointer_picture();
        if core::mem::replace(&mut self.shown_pointer, picture) != picture {
            trace::line(&alloc::format!("gui: pointer {}", picture.name()));
        }
        if picture != Pointer::Arrow || !self.draw_client_pointer() {
            self.canvas.cursor(self.x, self.y, picture);
        }
    }
}
