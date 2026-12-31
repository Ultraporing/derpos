//! Moving the focus and saying so: `WM_SETFOCUS` and `WM_KILLFOCUS` for the window itself, the focus notifications of
//! its controls (`EN_SETFOCUS` and the like), and `WM_ACTIVATE` when another window gets the keys.

use super::native::{self, Native};
use super::native_children::{BUTTON, CHECKBOX, EDIT, LISTBOX, RADIO, note};
use super::native_common::{self as common, COMBO};
use super::native_listview::LISTVIEW;
use super::native_notify::{self as notify, NM_KILLFOCUS, NM_SETFOCUS, Notify};
use super::native_tabs::TAB;
use crate::sync::Lock;

const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;

/// Tells that `at` (a control, or the window itself) got or lost the focus; `other` is the handle on the other side.
fn tell(w: &mut Native, at: Option<usize>, gained: bool, other: Option<usize>) {
    let Some(index) = at.filter(|&i| i < w.children.len()) else {
        let other = other.and_then(|i| w.children.get(i)).map_or(0, |c| c.handle);
        w.push(if gained { WM_SETFOCUS } else { WM_KILLFOCUS }, other, 0);
        return;
    };
    let child = &w.children[index];
    let (control, handle) = (child.control, child.handle);
    // the codes of getting and losing it
    let codes = match child.kind {
        EDIT => (0x100, 0x200),
        LISTBOX => (4, 5),
        COMBO => (3, 4),
        BUTTON | CHECKBOX | RADIO if child.common.notify => (6, 7),
        TAB | LISTVIEW => {
            return notify::send(w, index, if gained { NM_SETFOCUS } else { NM_KILLFOCUS }, Notify::default());
        }
        _ => return,
    };
    note(w, if gained { codes.0 } else { codes.1 }, control, handle);
}

/// Gives the focus to control `to`, or to the window itself.
pub fn set(w: &mut Native, to: Option<usize>) {
    let (from, to) = (w.focus, to.filter(|&i| i < w.children.len()));
    if from == to {
        return;
    }
    common::close(w);
    tell(w, from, false, to);
    w.focus = to;
    tell(w, to, true, from);
}

/// The window that has the keys, 0 for none.
static ACTIVE: Lock<u32> = Lock::new(0);

fn tell_window(id: u32, active: bool) {
    native::with(id, |w| {
        // only windows with a window procedure have someone to tell
        if w.wndproc == 0 || w.system || w.owner == 0 {
            return;
        }
        if active {
            w.push(WM_ACTIVATE, 1, 0);
        }
        tell(w, w.focus, active, None);
        if !active {
            w.push(WM_ACTIVATE, 0, 0);
        }
    });
}

/// The desktop gives the keys to program window `id` (`None`: to something of its own).
pub fn activate(id: Option<u32>) {
    let id = id.unwrap_or(0);
    let before = core::mem::replace(&mut *ACTIVE.lock(), id);
    if before != id {
        tell_window(before, false);
        tell_window(id, true);
    }
}
