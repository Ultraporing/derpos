//! A window's frame: title bar, its three buttons, the grip in the corner, and minimise and maximise.
//! Minimised windows are kept aside (`Desktop::hidden`): they are not drawn, hit or given keys.

use super::caption::SIZE;
use super::draw::Rect;
use super::{App, Desktop, TASKBAR, TITLE, native, native_menu, native_place, trace};

pub(super) struct Window {
    pub app: App,
    pub frame: Rect,
    /// The frame before the window was maximised.
    pub restore: Option<Rect>,
}

impl Window {
    pub fn title_bar(&self) -> Rect {
        Rect::new(self.frame.x + 2, self.frame.y + 2, self.frame.w - 4, TITLE)
    }

    pub fn close_button(&self) -> Rect {
        Rect::new(self.frame.x + self.frame.w - 22, self.frame.y + 4, SIZE, SIZE)
    }

    /// The smallest and the largest frame of a program window that set limits (`WM_GETMINMAXINFO`).
    pub fn limits(&self) -> Option<((i32, i32), (i32, i32))> {
        let App::Native(id) = self.app else { return None };
        let [min_w, min_h, max_w, max_h] = native::peek(id, |w| w.ext.limits).flatten()?;
        let (wide, high) = (4, TITLE + 4 + Window::menu_height(self.app));
        Some(((min_w + wide, min_h + high), (max_w + wide, max_h + high)))
    }

    /// The frame cut to the largest size the program allows; with `left` or `top` that side moves.
    pub fn cut(&self, mut frame: Rect, left: bool, top: bool) -> Rect {
        let Some((_, max)) = self.limits() else { return frame };
        let (over_w, over_h) = ((frame.w - max.0).max(0), (frame.h - max.1).max(0));
        (frame.w, frame.h) = (frame.w - over_w, frame.h - over_h);
        frame.x += if left { over_w } else { 0 };
        frame.y += if top { over_h } else { 0 };
        frame
    }

    /// Tells a program window that the user gave it a new size.
    pub fn resized(&self) {
        if let App::Native(id) = self.app {
            // the window of a DOS program (owned by no process) is scaled: its surface is the program's screen
            if native::peek(id, |w| w.owner == 0) != Some(false) {
                return;
            }
            let content = self.content();
            native_place::user_size(id, content.w, content.h, self.restore.is_some());
        }
    }

    /// A program window without a sizing frame keeps the size its program gave it (the windows of DOS programs,
    /// owned by no process, are scaled). Every other window can be resized and maximised.
    pub fn sizable(&self) -> bool {
        match self.app {
            App::Native(id) => {
                native::peek(id, |w| w.owner == 0 || w.place.style & native_place::THICK_FRAME != 0) == Some(true)
            }
            _ => true,
        }
    }

    pub fn maximise_button(&self) -> Option<Rect> {
        let close = self.close_button();
        self.sizable().then(|| Rect::new(close.x - 20, close.y, SIZE, SIZE))
    }

    pub fn minimise_button(&self) -> Rect {
        let close = self.close_button();
        let left = if self.sizable() { 40 } else { 20 };
        Rect::new(close.x - left, close.y, SIZE, SIZE)
    }

    /// The marked corner that resizes the window (`resize.rs` has the other edges).
    pub fn grip(&self) -> Option<Rect> {
        // not over the scroll bars of a program's window: their arrows lie in that corner (the edges still size it)
        let bars = matches!(self.app, App::Native(id) if native::peek(id, |w| w.ext.bars.iter().any(Option::is_some)) == Some(true));
        (self.sizable() && self.restore.is_none() && !bars)
            .then(|| Rect::new(self.frame.x + self.frame.w - 16, self.frame.y + self.frame.h - 16, 14, 14))
    }

    /// Height of the menu bar of a program's window, between the title and the content.
    pub fn menu_height(app: App) -> i32 {
        match app {
            App::Native(id) if native::peek(id, |w| w.menu != 0) == Some(true) => native_menu::BAR,
            _ => 0,
        }
    }

    pub fn menu_bar(&self) -> Option<Rect> {
        let height = Window::menu_height(self.app);
        (height != 0).then(|| Rect::new(self.frame.x + 2, self.frame.y + 2 + TITLE, self.frame.w - 4, height))
    }

    pub fn content(&self) -> Rect {
        let top = TITLE + Window::menu_height(self.app);
        Rect::new(self.frame.x + 2, self.frame.y + 2 + top, self.frame.w - 4, self.frame.h - 4 - top)
    }
}

/// Where the picture of program window `id` lies in `content`. Controls are drawn at their own size, so the picture
/// of a window that has some is not scaled while the frame differs from it (an edge is being dragged).
pub(super) fn shown(id: u32, content: Rect, size: (i32, i32)) -> Rect {
    if native::children(id).is_empty() { fit(content, size) } else { Rect::new(content.x, content.y, size.0, size.1) }
}

/// Where a program's picture of `size` is shown in `content`: as large as fits with its proportions.
pub(super) fn fit(content: Rect, size: (i32, i32)) -> Rect {
    let (w, h) = (size.0.max(1) as i64, size.1.max(1) as i64);
    let (cw, ch) = (content.w.max(1) as i64, content.h.max(1) as i64);
    let (fw, fh) = if cw * h <= ch * w { (cw, cw * h / w) } else { (ch * w / h, ch) };
    Rect::new(content.x + ((cw - fw) / 2) as i32, content.y + ((ch - fh) / 2) as i32, fw as i32, fh as i32)
}

impl Desktop<'_> {
    /// Maximises the top window, or gives it its old frame back.
    pub(super) fn toggle_maximised(&mut self) {
        let screen = Rect::new(0, 0, self.canvas.width, self.canvas.height - TASKBAR);
        let Some(window) = self.windows.last_mut() else { return };
        match window.restore.take() {
            Some(frame) => window.frame = frame,
            None => {
                window.restore = Some(window.frame);
                window.frame = window.cut(screen, false, false);
            }
        }
        window.resized();
        let change = if window.restore.is_some() { "maximised" } else { "restored" };
        trace::line(&alloc::format!("gui: window {change}"));
        self.drag = None;
    }

    /// Puts the top window away; its taskbar button brings it back.
    pub(super) fn minimise(&mut self) {
        if let Some(window) = self.windows.pop() {
            if let App::Native(id) = window.app {
                native_place::set_minimised(id, true, false);
            }
            self.hidden.push(window);
            trace::line("gui: window minimised");
        }
        self.drag = None;
    }

    /// Follows the programs that minimised or restored a window themselves (`ShowWindow`, `CloseWindow`).
    pub(super) fn follow_requests(&mut self) {
        for n in 0..self.natives.len() {
            let id = self.natives[n].0;
            if native::peek(id, |w| w.place.request.is_some()) != Some(true) {
                continue;
            }
            match native::with(id, |w| w.place.request.take()).flatten() {
                Some(true) => {
                    if let Some(at) = self.windows.iter().position(|w| w.app == App::Native(id)) {
                        native_place::set_minimised(id, true, false);
                        self.hidden.push(self.windows.remove(at));
                        trace::line(&alloc::format!("gui: program window {id} minimised"));
                    }
                }
                Some(false) => self.open(App::Native(id)),
                None => {}
            }
        }
    }
}
