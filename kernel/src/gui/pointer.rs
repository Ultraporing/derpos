//! The pointer of the desktop: clicks, drags and window moving.

use super::*;

impl Desktop<'_> {
    /// The left button went down at the pointer.
    pub(super) fn press(&mut self) {
        let (x, y) = (self.x, self.y);
        if self.login.is_some() {
            return;
        }
        if self.notice.is_some() {
            let screen = (self.canvas.width, self.canvas.height);
            if self.notice.as_ref().is_some_and(|n| n.press(screen, x, y)) {
                self.notice = None;
            }
            return;
        }
        if self.menu_press() {
            self.menu_click = true;
            return;
        }
        if self.browser.menu_open() {
            // the right-click menu takes the click, a click beside it only closes it
            if self.running {
                self.browser.close_menu();
            } else {
                self.collect_output();
                let screen = (self.canvas.width, self.canvas.height - TASKBAR);
                let viewer = self.browser.menu_click(unsafe { &mut *self.files }, x, y, screen);
                self.after_browser(viewer);
            }
            return;
        }
        let bar_y = self.canvas.height - TASKBAR;
        if y >= bar_y && startmenu::button(bar_y).contains(x, y) {
            self.start.toggle();
            return;
        }
        if self.start.open {
            if let Some(action) = self.start.press(bar_y, x, y) {
                self.start_action(action);
            }
            return;
        }
        if y >= bar_y {
            let bar = Rect::new(0, bar_y, self.canvas.width, TASKBAR);
            if tray::Tray::layout_button(bar).contains(x, y) {
                trace::line("gui: layout button clicked");
                self.open_settings(settings::Pg::Keyboard);
            } else if tray::Tray::clock_button(bar).contains(x, y) {
                trace::line("gui: clock clicked");
                self.open_settings(settings::Pg::DateTime);
            } else if let Some((app, _)) = self.task_buttons().into_iter().find(|(_, r)| r.contains(x, y)) {
                // the button of the window on top puts it away
                if self.windows.last().is_some_and(|w| w.app == app) {
                    self.minimise();
                } else {
                    self.open(app);
                }
            }
            return;
        }
        let Some(i) = self.windows.iter().rposition(|w| w.frame.contains(x, y)) else { return };
        let window = self.windows.remove(i);
        if window.close_button().contains(x, y) {
            if let App::Native(id) = window.app {
                // the program decides (WM_CLOSE), the window stays until it destroys it
                native::post(id, native::WM_CLOSE, 0, 0);
                self.windows.push(window);
                return;
            }
            if window.app == App::Viewer && self.viewer.as_mut().is_some_and(|v| !v.request_close()) {
                self.windows.push(window); // unsaved changes: the editor asks first
                return;
            }
            if window.app == App::Viewer {
                self.viewer = None;
            }
            if window.app == App::Settings {
                self.close_settings();
            }
            if window.app == App::TaskManager {
                self.close_task_manager();
            }
            if let App::Terminal(n) = window.app {
                self.close_terminal(n); // its programs end, its volumes are written back and let go
            }
            return;
        }
        let maximise = window.maximise_button().is_some_and(|b| b.contains(x, y));
        if maximise || window.minimise_button().contains(x, y) {
            self.windows.push(window);
            if maximise {
                self.toggle_maximised();
            } else {
                self.minimise();
            }
            return;
        }
        let (app, content) = (window.app, window.content());
        if window.grip().is_some_and(|g| g.contains(x, y)) {
            self.sizing = true;
            self.windows.push(window);
            return;
        }
        if window.title_bar().contains(x, y) && window.restore.is_none() {
            self.drag = Some((x - window.frame.x, y - window.frame.y));
        }
        self.windows.push(window);
        if !content.contains(x, y) {
            return;
        }
        match app {
            App::Terminal(_) => {
                self.scrolling = self.press_bar();
            }
            App::Settings => {
                if let Some(app) = self.settings.as_mut() {
                    app.press(content, x, y);
                    self.scrolling = true; // a list's thumb may follow the pointer
                }
            }
            App::TaskManager => {
                self.task_manager_press(x, y);
                self.scrolling = true; // the table's thumb may follow the pointer
            }
            App::Native(id) => {
                if let Some(point) = self.native_point(self.windows.last().unwrap()) {
                    native::mouse(id, native::WM_LBUTTONDOWN, 1, (point & 0xFFFF) as i32, (point >> 16) as i32);
                }
            }
            App::Files if self.running => {}
            App::Files if self.press_bar() => self.scrolling = true,
            App::Files => {
                self.collect_output();
                let viewer = self.browser.click(unsafe { &mut *self.files }, content, x, y);
                self.after_browser(viewer);
            }
            App::Viewer if self.press_bar() => self.scrolling = true,
            App::Viewer => {
                if let Some(v) = &mut self.viewer {
                    v.click(unsafe { &mut *self.files }, content, x, y);
                }
                self.after_viewer();
            }
        }
    }

    /// The button went up after it had grabbed a row of the file browser.
    pub(super) fn drop(&mut self) {
        let content = self.windows.iter().find(|w| w.app == App::Files).map(|w| w.content());
        let Some(content) = content.filter(|_| !self.running) else {
            self.browser.release_nowhere();
            return;
        };
        self.collect_output();
        let viewer = self.browser.release(unsafe { &mut *self.files }, content, self.x, self.y);
        self.after_browser(viewer);
    }

    /// The right button went down: in the file list it opens the context menu, anywhere else it closes it.
    pub(super) fn right_press(&mut self) {
        let (x, y) = (self.x, self.y);
        self.browser.close_menu();
        // the task manager does not use `files`: its menu works while a command runs
        let tasks = self.windows.iter().rfind(|w| w.frame.contains(x, y)).is_some_and(|w| w.app == App::TaskManager);
        if self.login.is_some()
            || self.notice.is_some()
            || self.start.open
            || (self.running && !tasks)
            || y >= self.canvas.height - TASKBAR
        {
            return;
        }
        let Some(window) = self.windows.iter().rfind(|w| w.frame.contains(x, y)) else { return };
        if window.app == App::TaskManager && window.content().contains(x, y) {
            self.open(App::TaskManager); // raise it
            self.task_manager_right_press(x, y);
            return;
        }
        if window.app != App::Files || !window.content().contains(x, y) {
            return;
        }
        self.open(App::Files); // raise it
        let content = self.windows.last().map_or(Rect::new(0, 0, 0, 0), |w| w.content());
        self.browser.open_menu(content, x, y, (self.canvas.width, self.canvas.height - TASKBAR));
    }

    pub(super) fn pointer(&mut self, event: mouse::Event) {
        let before = (self.x, self.y);
        let device = self.device;
        let (x, y) = match event.absolute {
            Some((x, y)) => {
                let scale = |part: u16, size: i32| (i64::from(part) * i64::from(size - 1) / 0xFFFF) as i32;
                // an absolute device reports places on the screen: find them in the turned picture
                match console::framebuffer() {
                    Some((_, width, height, ..)) => {
                        let (px, py) = (scale(x, width as i32) as usize, scale(y, height as i32) as usize);
                        let (x, y) = crate::screen::mode().source(px, py, width, height);
                        (x as i32, y as i32)
                    }
                    None => (self.x, self.y),
                }
            }
            None => (self.x + event.dx, self.y + event.dy),
        };
        // a tablet moves by the difference to its last place, a mouse by what it reports
        self.device = (x.clamp(0, self.canvas.width - 1), y.clamp(0, self.canvas.height - 1));
        let moved = match event.absolute {
            Some(_) => (self.device.0 - device.0, self.device.1 - device.1),
            None => (event.dx, event.dy),
        };
        (self.x, self.y) = (x.clamp(0, self.canvas.width - 1), y.clamp(0, self.canvas.height - 1));
        let held = core::mem::replace(&mut self.buttons, event.buttons);
        let (left, was_down) = (event.left(), held & mouse::Event::LEFT != 0);
        if self.login.is_some() {
            return; // the login screen takes the keyboard only
        }
        self.confine(left && !was_down);
        let bar_y = self.canvas.height - TASKBAR;
        self.start.hover(bar_y, self.x, self.y);
        if left && !was_down {
            self.press();
        }
        if event.buttons & mouse::Event::RIGHT != 0 && held & mouse::Event::RIGHT == 0 {
            self.right_press();
        }
        self.program_mouse(moved, held, &event);
        self.terminal_mouse(moved, &event);
        let menu = self.menu_click || native_menu::shown().is_some();
        self.menu_click &= left;
        if !menu && let Some(App::Native(id)) = self.windows.last().map(|w| w.app) {
            let point = self.native_point(self.windows.last().unwrap());
            if let Some(point) = point {
                let (x, y) = ((point & 0xFFFF) as i32, (point >> 16) as i32);
                let keys = native_mouse::keys(event.buttons);
                if !left && was_down {
                    native::mouse(id, native::WM_LBUTTONUP, keys, x, y);
                } else if before != (self.x, self.y) {
                    native::mouse(id, native::WM_MOUSEMOVE, keys, x, y);
                }
            }
        }
        if !left {
            // a program window is resized when the button comes up: not for every step of the drag
            if self.sizing
                && let Some(window) = self.windows.last()
            {
                window.resized();
            }
            self.drag = None;
            self.sizing = false;
            if core::mem::take(&mut self.scrolling) {
                self.release_bars();
            }
            if was_down && self.browser.holding() {
                self.drop();
            }
        }
        if event.wheel != 0 {
            self.wheel(event.wheel);
        }
        if self.scrolling {
            self.drag_bar();
        }
        if self.sizing {
            let (screen_w, screen_h) = (self.canvas.width, self.canvas.height - TASKBAR);
            if let Some(window) = self.windows.last_mut() {
                window.frame.w = (self.x - window.frame.x + 8)
                    .clamp(300.min(screen_w), (screen_w - window.frame.x).max(300.min(screen_w)));
                window.frame.h = (self.y - window.frame.y + 8)
                    .clamp(180.min(screen_h), (screen_h - window.frame.y).max(180.min(screen_h)));
            }
        }
        if let (Some((ox, oy)), Some(window)) = (self.drag, self.windows.last_mut()) {
            // part of the title bar must stay reachable
            window.frame.x = (self.x - ox).clamp(60 - window.frame.w, self.canvas.width - 60);
            window.frame.y = (self.y - oy).clamp(0, self.canvas.height - TASKBAR - TITLE);
        }
    }
}
