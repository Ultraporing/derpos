//! Scrolling the windows of the desktop: the shared scroll bar (`widgets::Scrollbar`) of the terminal, the file
//! explorer, the text editor and the settings, the mouse wheel for the window under the pointer, Page Up and
//! Page Down in a terminal.

use super::draw::Rect;
use super::widgets::WHEEL_ROWS;
use super::{App, Desktop, trace};
use crate::text;
use alloc::format;

impl Desktop<'_> {
    /// The terminal on top and its content area.
    fn top_terminal(&self) -> Option<(usize, Rect)> {
        let window = self.windows.last()?;
        match window.app {
            App::Terminal(n) => Some((n, window.content())),
            _ => None,
        }
    }

    /// Wheel steps (positive: up, towards the start) scroll the window under the pointer, not the one on top.
    pub(super) fn wheel(&mut self, steps: i32) {
        if self.login.is_some() || self.notice.is_some() || self.start.open || self.browser.menu_open() {
            return;
        }
        let (x, y) = (self.x, self.y);
        let Some(window) = self.windows.iter().rfind(|w| w.frame.contains(x, y)) else { return };
        let (app, content) = (window.app, window.content());
        if !content.contains(x, y) {
            return;
        }
        match app {
            App::Terminal(n) => self.terms[n].terminal.scroll(steps.saturating_mul(WHEEL_ROWS), content),
            App::Files => self.browser.wheel(steps, content, x, y),
            App::Viewer => {
                if let Some(v) = self.viewer.as_mut() {
                    v.wheel(steps, content);
                }
            }
            App::Settings => {
                if let Some(app) = self.settings.as_mut() {
                    app.wheel(content, x, y, steps);
                }
            }
            App::TaskManager => self.task_manager_wheel(steps),
            _ => {}
        }
        self.report("wheel", app, content);
    }

    /// With `gui trace`: where the view of a window stands after the bar or the wheel moved it (the regression
    /// tests read the line): `gui: scroll <window> wheel|press|drag <first row> of <furthest first row>`.
    fn report(&self, cause: &str, app: App, content: Rect) {
        if !trace::on() {
            return;
        }
        let (name, view) = match app {
            App::Terminal(n) => ("terminal", self.terms[n].terminal.view(content)),
            App::Files => ("explorer", self.browser.list_view(content).1),
            App::Viewer => match self.viewer.as_ref() {
                Some(v) => ("editor", v.view(content)),
                None => return,
            },
            _ => return,
        };
        trace::line(&format!("gui: scroll {name} {cause} {} of {}", view.at(), view.limit()));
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

    /// A press at the pointer in the window on top: true if it hit a scroll bar (arrow, track or thumb). The
    /// view has moved then; a grabbed thumb goes on following the pointer (`drag_bar`).
    pub(super) fn press_bar(&mut self) -> bool {
        let Some(window) = self.windows.last() else { return false };
        let (app, content, x, y) = (window.app, window.content(), self.x, self.y);
        let hit = match app {
            App::Terminal(n) => self.terms[n].terminal.press_bar(content, x, y),
            App::Files if !self.running => self.browser.press_bar(content, x, y),
            App::Viewer => self.viewer.as_mut().is_some_and(|v| v.press_bar(content, x, y)),
            _ => false,
        };
        if hit {
            self.report("press", app, content);
        }
        hit
    }

    /// The pointer moved with the left button held on a bar: a grabbed thumb follows it.
    pub(super) fn drag_bar(&mut self) {
        let Some(window) = self.windows.last() else { return };
        let (app, content, x, y) = (window.app, window.content(), self.x, self.y);
        let moved = match app {
            App::Terminal(n) => self.terms[n].terminal.drag_bar(content, y),
            App::Files => self.browser.drag_bar(content, y),
            App::Viewer => self.viewer.as_mut().is_some_and(|v| v.drag_bar(content, y)),
            App::Settings => {
                if let Some(app) = self.settings.as_mut() {
                    app.drag(x, y);
                }
                false
            }
            App::TaskManager => {
                self.task_manager_drag(y);
                false
            }
            _ => false,
        };
        if moved {
            self.report("drag", app, content);
        }
    }

    /// The button went up: no thumb is held any more.
    pub(super) fn release_bars(&mut self) {
        for term in self.terms.iter_mut() {
            term.terminal.release_bar();
        }
        self.browser.release_bar();
        if let Some(v) = self.viewer.as_mut() {
            v.release_bar();
        }
        if let Some(app) = self.settings.as_mut() {
            app.release();
        }
        if let Some(app) = self.taskmgr.as_mut() {
            app.release();
        }
    }
}
