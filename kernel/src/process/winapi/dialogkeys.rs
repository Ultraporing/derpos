//! Keyboard focus and disabled windows: `SetFocus`, `GetFocus`, `EnableWindow`, `IsWindowEnabled`, the tab order
//! (`GetNextDlgTabItem`, `GetNextDlgGroupItem`) and the dialog's keys, which derpbase.dll's `IsDialogMessage` hands
//! over (`DerpDialogKey`). The controls themselves are in gui/native_children.rs.

use super::*;
use crate::gui::native::{self, CHILD_BASE};
use crate::gui::native_children as children;
use crate::gui::native_dialog as dialog;

/// The handle of control `index` of window `id`, or 0.
fn child_handle(id: u32, index: Option<usize>) -> u64 {
    index.and_then(|i| native::peek(id, |w| w.children.get(i).map(|c| c.handle))).flatten().unwrap_or(0)
}

/// The window and the place of a control of this program.
fn child_of(p: &Process, handle: u64) -> Option<(u32, usize)> {
    let at = control_of(p, handle)? - CHILD_BASE;
    Some(((at / 256) as u32, (at % 256) as usize))
}

/// The window or control that has the keys, as far as the program's messages say which of its windows that is.
fn focused(p: &Process) -> u64 {
    let id = p.winx.focus_window;
    match native::peek(id, |w| (w.owner, w.focus)) {
        Some((owner, focus)) if owner == p.id as u32 => match child_handle(id, focus) {
            0 => WND_BASE + id as u64,
            child => child,
        },
        _ => 0,
    }
}

/// `SetFocus`: the control gets the keys, or with a window none of its controls does. Answers who had them.
fn set_focus(p: &mut Process, handle: u64) -> u64 {
    let before = focused(p);
    let target = match child_of(p, handle) {
        Some((id, index)) if children::child_enabled(handle) == Some(true) => Some((id, Some(index))),
        Some(_) => None,
        None => window_of(p, handle).map(|id| (id, None)),
    };
    let Some((id, child)) = target else { return 0 };
    native::with(id, |w| {
        if w.focus != child {
            crate::gui::native_common::close(w);
        }
        (w.focus, w.cues) = (child, child.is_some());
    });
    p.winx.focus_window = id;
    before
}

/// `EnableWindow`: nonzero if the window was disabled before.
fn enable(p: &Process, handle: u64, enable: bool) -> u64 {
    if control_of(p, handle).is_some() {
        return children::enable_child(handle, enable).unwrap_or(false) as u64;
    }
    let Some(id) = window_of(p, handle) else { return 0 };
    native::with(id, |w| {
        if !enable {
            crate::gui::native_common::close(w);
            w.pressed = None;
        }
        core::mem::replace(&mut w.disabled, !enable) as u64
    })
    .unwrap_or(0)
}

fn enabled(p: &Process, handle: u64) -> bool {
    match control_of(p, handle) {
        Some(_) => children::child_enabled(handle) == Some(true),
        None => window_of(p, handle).and_then(|id| native::peek(id, |w| !w.disabled)) == Some(true),
    }
}

/// `GetNextDlgTabItem(dialog, control, previous)` and `GetNextDlgGroupItem`.
fn next_item(p: &Process, [window, control, previous, _]: [u64; 4], group: bool) -> u64 {
    let Some(id) = window_of(p, window) else { return 0 };
    let from = child_of(p, control).filter(|c| c.0 == id).map(|c| c.1);
    let backwards = previous as u32 != 0;
    let next = native::peek(id, |w| match (group, from) {
        (false, _) => dialog::next_tab(&w.children, from, backwards),
        (true, Some(from)) => dialog::next_in_group(&w.children, from, backwards),
        (true, None) => dialog::next_tab(&w.children, None, backwards),
    });
    child_handle(id, next.flatten())
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let result = match name {
        "SetFocus" => set_focus(p, a[0]),
        "GetFocus" => focused(p),
        "EnableWindow" => enable(p, a[0], a[1] as u32 != 0),
        "IsWindowEnabled" => enabled(p, a[0]) as u64,
        "GetNextDlgTabItem" => next_item(p, a, false),
        "GetNextDlgGroupItem" => next_item(p, a, true),
        // DerpDialogKey(dialog, message, wparam): 1 if the key moved the focus or pressed a button; also the dialog
        // messages derpbase.dll cannot answer itself: DM_GETDEFID and DM_SETDEFID
        "DerpDialogKey" => window_of(p, a[0]).map_or(0, |id| match a[1] as u32 {
            0x400 => dialog::default_id(id),
            0x401 => {
                dialog::set_default(id, a[2] & 0xFFFF);
                1
            }
            message => dialog::window_key(id, message, a[2], p.winx.key_mods & 1 != 0) as u64,
        }),
        _ => return Done::Next,
    };
    Done::Return(result)
}
