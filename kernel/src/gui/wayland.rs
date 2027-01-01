//! The desktop's side of the Wayland server (`process/wayland/`): a round of it, with the window that has the keyboard
//! and the one under the pointer.

use super::*;

impl Desktop<'_> {
    pub(super) fn serve_wayland(&mut self) {
        let covered = self.login.is_some() || self.start.open || self.notice.is_some();
        let pointer = match self.window_at(self.x, self.y).map(|i| &self.windows[i]) {
            Some(window) if !covered && window.content().contains(self.x, self.y) => match window.app {
                App::Native(id) => Some(id),
                _ => None,
            },
            _ => None,
        };
        let focus = if covered { None } else { self.key_window() };
        let screen = (self.canvas.width, self.canvas.height);
        self.wayland.tick(screen, focus, pointer);
    }
}
