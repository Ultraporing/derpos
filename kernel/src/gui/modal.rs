//! Disabled program windows (`EnableWindow`, the owner of a modal dialog or message box): they take no clicks and no
//! keys, and the window that keeps one disabled stays above it.

use super::{App, Desktop, native};

/// Has the program disabled the window?
pub fn disabled(id: u32) -> bool {
    native::peek(id, |w| w.disabled) == Some(true)
}

fn owner_of(app: App) -> u32 {
    match app {
        App::Native(id) => native::peek(id, |w| w.owner_window).unwrap_or(0),
        _ => 0,
    }
}

impl Desktop<'_> {
    /// The top window together with the disabled windows right below it that it (in a chain) belongs to.
    pub(super) fn modal_chain(&self) -> usize {
        let owns = |pair: &&[super::Window]| matches!(pair[0].app, App::Native(id) if id == owner_of(pair[1].app) && disabled(id));
        1 + self.windows.windows(2).rev().take_while(owns).count()
    }

    /// The window that was opened for the disabled window `id`, the newest first.
    fn modal_of(&self, id: u32) -> Option<usize> {
        self.windows.iter().rposition(|w| owner_of(w.app) == id)
    }

    /// A disabled window that came to the top lets its dialog come above it (a chain of them too).
    pub(super) fn keep_modal_on_top(&mut self) {
        for _ in 0..self.windows.len() {
            let Some(&App::Native(id)) = self.windows.last().map(|w| &w.app) else { return };
            let Some(at) = self.modal_of(id).filter(|_| disabled(id)) else { return };
            let window = self.windows.remove(at);
            self.windows.push(window);
        }
    }

    /// A press on a disabled window only raises it (and so its dialog); true if the press is used up by that. Its
    /// close button still asks the program to close while no dialog explains why it is disabled.
    pub(super) fn disabled_press(&mut self) -> bool {
        let Some(at) = self.window_at(self.x, self.y) else { return false };
        let App::Native(id) = self.windows[at].app else { return false };
        if !disabled(id) {
            return false;
        }
        let window = self.windows.remove(at);
        let close = window.close_button().contains(self.x, self.y);
        self.windows.push(window);
        if close && self.modal_of(id).is_none() {
            native::post(id, native::WM_CLOSE, 0, 0);
        }
        self.keep_modal_on_top();
        true
    }
}
