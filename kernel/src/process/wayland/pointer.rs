//! The desktop's pointer where it is not a window's: over popups, which lie above the windows, and the clicks that
//! dismiss popups; the picture of the pointer a client asked for.

use super::compose::Image;
use super::seat::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use super::*;

/// The pointer as the desktop has it.
#[derive(Clone, Copy)]
pub struct Pointer {
    pub at: (i32, i32),
    /// The buttons held (`input::MouseEvent`'s bits), now and before this event.
    pub buttons: u8,
    pub held: u8,
    /// Steps of the wheel, positive towards the user.
    pub wheel: i32,
    /// The program window whose content is at the pointer.
    pub window: Option<u32>,
}

const BUTTONS: [(u8, u32); 3] = [(1, BTN_LEFT), (2, BTN_RIGHT), (4, BTN_MIDDLE)];

/// A picture to draw at the pointer and where its hot spot lies in it; `None`: no pointer.
pub type Shape<'a> = Option<(&'a Image, (i32, i32))>;

impl Server {
    /// The popup at a point of the screen: its client and surface, and the point in the surface. `covered` says that
    /// another window lies over the popup's own at that point.
    pub(super) fn popup_at(&self, (x, y): (i32, i32), covered: &dyn Fn(u32) -> bool) -> Option<(u64, u32, (i32, i32))> {
        for client in self.clients.iter().rev() {
            for &surface in client.conn.popups.iter().rev() {
                let Some((_, left, top)) = client.conn.layer(surface) else { continue };
                if client.conn.window_of(surface).is_none_or(covered) {
                    continue;
                }
                let local = (x - left, y - top);
                if client.conn.hit(surface, local.0, local.1, 0).is_some() {
                    return Some((client.id, surface, local));
                }
            }
        }
        None
    }

    /// The pictures of the popups that hang on program window `window`, bottom to top, with their places.
    pub fn popups(&self, window: u32) -> impl Iterator<Item = (&Image, i32, i32)> {
        self.clients.iter().flat_map(move |client| {
            let own = client.conn.popups.iter().filter(move |&&s| client.conn.window_of(s) == Some(window));
            own.filter_map(|&s| client.conn.layer(s))
        })
    }

    /// True if the event was for a popup, or only dismissed popups: no window gets it then.
    pub fn pointer(&mut self, event: Pointer, covered: &dyn Fn(u32) -> bool) -> bool {
        if self.dragging() {
            self.drag_pointer(&event, covered);
            return true;
        }
        if self.swallow {
            self.swallow = event.buttons != 0;
            return true;
        }
        let pressed = event.buttons & !event.held;
        let popup = self.popup_at(event.at, covered);
        // a button held since it went down in a popup stays with it, unless a grab lets the pointer go on
        let stays = self.pressed.filter(|_| event.held != 0 && popup.is_none());
        let to = popup.or_else(|| {
            let (client, surface) = stays?;
            let (_, left, top) = self.clients.iter().find(|c| c.id == client)?.conn.layer(surface)?;
            Some((client, surface, (event.at.0 - left, event.at.1 - top)))
        });
        self.over = popup.map(|p| (p.0, p.1));
        if let Some((id, surface, (x, y))) = to {
            if pressed != 0 {
                self.pressed = Some((id, surface));
            }
            let Some(conn) = self.client(id) else { return true };
            conn.motion(surface, x, y);
            for (bit, button) in BUTTONS {
                if (event.buttons ^ event.held) & bit != 0 {
                    conn.button(surface, (x, y), button, event.buttons & bit != 0);
                }
            }
            if event.wheel != 0 {
                conn.wheel((-event.wheel * 120).clamp(-32760, 32760) as i16);
            }
            return true;
        }
        if event.buttons == 0 {
            self.pressed = None;
        }
        if pressed != 0 {
            let mut dismissed = false;
            for client in &mut self.clients {
                let Some(popup) = client.conn.grabbing() else { continue };
                // the client's own windows get the click and decide themselves
                let own = event.window.is_some() && client.conn.surface_of(event.window).is_some();
                if !own || client.conn.window_of(popup) != event.window {
                    client.conn.dismiss_grabs();
                    dismissed = true;
                }
            }
            self.swallow = dismissed;
            return dismissed;
        }
        false
    }

    /// What the pointer looks like at (x, y), if a client there said so.
    pub fn cursor(&self, window: Option<u32>) -> Option<Shape<'_>> {
        let client = self.clients.iter().find(|c| {
            let pointed = c.conn.pointed.map(|s| c.conn.root_of(s).0);
            match self.over {
                Some((id, popup)) => id == c.id && pointed == Some(popup),
                None => pointed.is_some() && pointed == c.conn.surface_of(window),
            }
        })?;
        let cursor = client.conn.cursor?;
        let picture = cursor.surface.and_then(|s| client.conn.content(s));
        Some(picture.map(|p| (p, cursor.hotspot)))
    }
}
