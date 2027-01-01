//! The desktop's side of the Wayland server (`process/wayland/`): a round of it, with the window that has the keyboard
//! and the one under the pointer, and the popups and pointer pictures it draws for its clients.

use super::*;
use crate::process::{Pointer, World};

/// Is the point of the screen hidden from program window `window`'s popups: another window above it, or what covers
/// all windows?
fn covered(windows: &[Window], window: u32, x: i32, y: i32) -> bool {
    let above = windows.iter().skip_while(|w| w.app != App::Native(window)).skip(1);
    !windows.iter().any(|w| w.app == App::Native(window)) || { above }.any(|w| w.frame.contains(x, y))
}

impl Desktop<'_> {
    fn over_everything(&self) -> bool {
        self.login.is_some() || self.start.open || self.notice.is_some() || self.unlock_box_open()
    }

    /// The program window whose content is at the pointer.
    pub(super) fn window_under(&self) -> Option<u32> {
        let window = self.window_at(self.x, self.y).map(|i| &self.windows[i])?;
        match window.app {
            App::Native(id) if !self.over_everything() && window.content().contains(self.x, self.y) => Some(id),
            _ => None,
        }
    }

    pub(super) fn serve_wayland(&mut self) {
        let (pointer, focus) = (self.window_under(), self.key_window());
        let world = World { screen: (self.canvas.width, self.canvas.height), taskbar: TASKBAR };
        self.wayland.tick(world, focus, pointer);
    }

    /// A pointer event for a popup (true: no window gets it).
    pub(super) fn wayland_pointer(&mut self, held: u8, wheel: i32) -> bool {
        // a window that is being moved or sized keeps the pointer
        if self.drag.is_some() || self.sizing.is_some() || self.scrolling {
            return false;
        }
        let event = Pointer { at: (self.x, self.y), buttons: self.buttons, held, wheel, window: self.window_under() };
        let bar = self.canvas.height - TASKBAR;
        let (all, windows) = (self.over_everything(), &self.windows);
        let (x, y) = event.at;
        self.wayland.pointer(event, &|window| all || y >= bar || covered(windows, window, x, y))
    }

    /// What is being dragged, at the pointer.
    pub(super) fn draw_dragged(&mut self) {
        if let Some((picture, x, y)) = self.wayland.drag_icon((self.x, self.y)) {
            self.canvas.blend(x, y, picture);
        }
    }

    /// The pointer a client asked for, if it is in one of its surfaces: true if it was dealt with.
    pub(super) fn draw_client_pointer(&mut self) -> bool {
        let window = self.window_under();
        let Some(shape) = self.wayland.cursor(window) else { return false };
        if let Some((picture, hotspot)) = shape {
            self.canvas.blend(self.x - hotspot.0, self.y - hotspot.1, picture);
        }
        true
    }
}
