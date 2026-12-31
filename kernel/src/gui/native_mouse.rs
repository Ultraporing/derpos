//! The mouse of program windows beyond the left button and positions: the other buttons, the wheel, raw movement
//! (`WM_INPUT`, what games turn with) and `ClipCursor`. Only the top window gets any of it, and nothing while the
//! start menu or a message box is open.

use super::native::{self, Event};
use super::*;

pub const WM_INPUT: u32 = 0x00FF;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;

/// The `MK_` flags of the held buttons.
pub fn keys(buttons: u8) -> u64 {
    u64::from(buttons & 3) | if buttons & mouse::Event::MIDDLE != 0 { 0x10 } else { 0 }
}

/// A `WM_INPUT` carries its report in `lparam` (the handle that `GetRawInputData` unpacks): dx, dy, the button
/// changes (`RI_MOUSE_*`) and the wheel's turn, 16 bits each.
fn pack(dx: i32, dy: i32, changes: u16, wheel: i32) -> u64 {
    let short = |v: i32| u64::from(v.clamp(i16::MIN.into(), i16::MAX.into()) as u16);
    short(dx) | short(dy) << 16 | u64::from(changes) << 32 | short(wheel) << 48
}

pub fn unpack(packed: u64) -> (i16, i16, u16, i16) {
    (packed as u16 as i16, (packed >> 16) as u16 as i16, (packed >> 32) as u16, (packed >> 48) as u16 as i16)
}

/// Adds a report; movement that nobody has read yet is summed, not replaced.
fn post_raw(id: u32, dx: i32, dy: i32, changes: u16, wheel: i32) {
    native::with(id, |w| {
        if changes == 0
            && let Some(at) = native::last_movement(&w.events, WM_INPUT)
        {
            let last = &mut w.events[at];
            let (x, y, old, turn) = unpack(last.lparam);
            if old == 0 && turn == 0 && wheel == 0 {
                last.lparam = pack(dx.saturating_add(x.into()), dy.saturating_add(y.into()), 0, 0);
                return;
            }
        }
        if w.events.len() < 256 {
            w.events.push_back(Event::new(WM_INPUT, 0, pack(dx, dy, changes, wheel)));
            crate::task::wake(crate::task::message_key(w.owner));
        }
    });
}

impl Desktop<'_> {
    /// The program window that has the mouse: the top one, with nothing of the desktop open above it.
    fn mouse_window(&self) -> Option<u32> {
        match self.windows.last().map(|w| w.app) {
            Some(App::Native(id)) if !self.start.open && self.notice.is_none() && !super::modal::disabled(id) => {
                Some(id)
            }
            _ => None,
        }
    }

    /// Alt+Tab: the window at the bottom comes to the top, and a program that held the pointer loses it.
    pub(super) fn switch_window(&mut self) {
        if let Some((_, holding)) = &mut self.grip {
            *holding = false;
        }
        if self.windows.len() > 1 {
            // a dialog and the windows it keeps disabled go to the back together
            let together = self.modal_chain();
            self.windows.rotate_right(together);
            self.sync_focus();
        }
    }

    /// The start menu or a notice over the program takes the pointer away from it.
    pub(super) fn release_pointer_if_covered(&mut self) {
        let covered = self.start.open || self.notice.is_some();
        if let Some((_, holding)) = &mut self.grip {
            *holding &= !covered;
        }
    }

    /// Keeps the pointer inside a window that asked for it. The start menu key, closing the window and the end of
    /// the program release it; once released, it is held again only after a click into the window, so that the
    /// title bar and the rest of the desktop stay within reach.
    pub(super) fn confine(&mut self, click: bool) {
        let wanted = self.mouse_window().filter(|&id| native::with(id, |w| w.clip) == Some(true));
        let Some(id) = wanted else {
            if let Some((_, holding)) = &mut self.grip {
                *holding = false;
            }
            return;
        };
        let Some(area) = self.windows.last().map(|w| w.content()) else { return };
        let inside = area.contains(self.x, self.y);
        if self.grip == Some((id, false)) && !(click && inside) {
            return;
        }
        self.grip = Some((id, true));
        self.x = self.x.clamp(area.x, area.x + area.w.max(1) - 1);
        self.y = self.y.clamp(area.y, area.y + area.h.max(1) - 1);
    }

    /// A DOS program in text mode in the terminal window on top gets the pointer too if it asked for it. Not Linux and
    /// Windows programs: their records hold places in the terminal, which nobody works out here yet (docs/input.md).
    pub(super) fn terminal_mouse(&self, moved: (i32, i32), event: &mouse::Event) {
        if self.start.open || self.notice.is_some() {
            return;
        }
        let Some(App::Terminal(n)) = self.windows.last().map(|w| w.app) else { return };
        let Some(slot) = self.terms.get(n).and_then(|t| t.slot) else { return };
        let target = input::Target::console(slot);
        if input::wants_pointer(target) && !process::has_foreground(target) {
            let (dx, dy) = moved;
            input::send_mouse(target, mouse::Event { dx, dy, absolute: None, ..*event });
        }
    }

    /// The pointer in a program's window: client coordinates for its messages (the picture may be scaled).
    pub(super) fn native_point(&self, window: &super::window::Window) -> Option<u64> {
        let App::Native(id) = window.app else { return None };
        let size = self.natives.iter().find(|n| n.0 == id).map(|n| (n.2, n.3))?;
        let shown = super::window::shown(id, window.content(), size);
        let back =
            |at: i32, from: i32, to: i32| (i64::from(at) * i64::from(to) / i64::from(from.max(1))) as u64 & 0xFFFF;
        (shown.contains(self.x, self.y) && window.content().contains(self.x, self.y))
            .then(|| back(self.y - shown.y, shown.h, size.1) << 16 | back(self.x - shown.x, shown.w, size.0))
    }

    pub(super) fn program_mouse(&mut self, moved: (i32, i32), held: u8, event: &mouse::Event) {
        let Some(id) = self.mouse_window() else { return };
        let changed = held ^ event.buttons;
        // RI_MOUSE_*: two bits (down, up) per button; 0x800 is the wheel
        let mut changes = 0u16;
        for button in 0..3 {
            if changed & 1 << button != 0 {
                changes |= if event.buttons & 1 << button != 0 { 1 } else { 2 } << (button * 2);
            }
        }
        let wheel = event.wheel.saturating_mul(120);
        if wheel != 0 {
            changes |= 0x800;
        }
        if native::with(id, |w| w.raw_mouse) == Some(true) && (moved != (0, 0) || changes != 0) {
            post_raw(id, moved.0, moved.1, changes, wheel);
        }
        let Some(point) = self.windows.last().and_then(|w| self.native_point(w)) else { return };
        let (x, y) = ((point & 0xFFFF) as i32, (point >> 16) as i32);
        let keys = keys(event.buttons);
        for (button, down, up) in
            [(mouse::Event::RIGHT, WM_RBUTTONDOWN, WM_RBUTTONUP), (mouse::Event::MIDDLE, WM_MBUTTONDOWN, WM_MBUTTONUP)]
        {
            if changed & button != 0 {
                native::mouse(id, if event.buttons & button != 0 { down } else { up }, keys, x, y);
            }
        }
        if wheel != 0 && !super::native_children::wheel(id, x, y, event.wheel.saturating_neg()) {
            let turn = u64::from(wheel.clamp(i16::MIN.into(), i16::MAX.into()) as u16);
            // unlike the other mouse messages, the wheel's gives the place on the screen
            let (left, top) = super::native_place::origin(id);
            native::post(id, WM_MOUSEWHEEL, turn << 16 | keys, super::native_place::lparam_pair(left + x, top + y));
        }
    }
}
