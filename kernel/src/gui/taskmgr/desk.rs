//! What the desktop does with the Task Manager window: open it (start menu, Ctrl+Shift+Esc), close it, and hand
//! it the pointer, the wheel and the keys.

use super::TaskManager;
use crate::gui::{App, Desktop, trace};
use alloc::boxed::Box;

impl Desktop<'_> {
    /// Opens the window, or raises it. Needs a session, like every window of the start menu.
    pub(in crate::gui) fn open_task_manager(&mut self) {
        if self.login.is_some() || crate::session::require(crate::session::Right::Desktop).is_err() {
            return;
        }
        if self.taskmgr.is_none() {
            self.taskmgr = Some(Box::new(TaskManager::new()));
        }
        self.open(App::TaskManager);
    }

    pub(in crate::gui) fn close_task_manager(&mut self) {
        self.taskmgr = None;
        self.windows.retain(|w| w.app != App::TaskManager);
        self.hidden.retain(|w| w.app != App::TaskManager);
        trace::line("gui: taskmgr closed");
    }

    /// Once per frame, also while the window is minimised: the graphs go on.
    pub(in crate::gui) fn task_manager_service(&mut self) {
        let Some(app) = self.taskmgr.as_mut() else { return };
        app.tick();
        if let Some((title, text)) = app.notice.take() {
            self.notify(&title, &text);
        }
    }

    fn task_manager_content(&self) -> Option<crate::gui::draw::Rect> {
        self.windows.iter().find(|w| w.app == App::TaskManager).map(|w| w.content())
    }

    pub(in crate::gui) fn task_manager_key(&mut self, c: char) {
        let Some(content) = self.task_manager_content() else { return };
        if let Some(app) = self.taskmgr.as_mut() {
            app.key(content, c);
        }
        self.task_manager_service();
    }

    pub(in crate::gui) fn task_manager_press(&mut self, x: i32, y: i32) {
        let Some(content) = self.task_manager_content() else { return };
        if let Some(app) = self.taskmgr.as_mut() {
            app.press(content, x, y);
        }
        self.task_manager_service();
    }

    pub(in crate::gui) fn task_manager_right_press(&mut self, x: i32, y: i32) {
        let Some(content) = self.task_manager_content() else { return };
        if let Some(app) = self.taskmgr.as_mut() {
            app.right_press(content, x, y);
        }
    }

    pub(in crate::gui) fn task_manager_drag(&mut self, y: i32) {
        let Some(content) = self.task_manager_content() else { return };
        if let Some(app) = self.taskmgr.as_mut() {
            app.drag(content, y);
        }
    }

    pub(in crate::gui) fn task_manager_wheel(&mut self, steps: i32) {
        let Some(content) = self.task_manager_content() else { return };
        if let Some(app) = self.taskmgr.as_mut() {
            app.wheel(content, steps);
        }
    }
}
