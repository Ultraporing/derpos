//! The messages of the tab control (gui/native_tabs.rs); `TCITEMW` in the program's layout.

use super::*;
use crate::gui::native_common as common;
use crate::gui::native_tabs::{STRIP, TABS};

const FAILED: u64 = u64::MAX;
const TCIF_TEXT: u32 = 1;
const TCIF_PARAM: u32 = 8;
/// What the page's frame takes from the control's rectangle at the left, right and bottom.
const BORDER: i32 = 4;

/// Where the caption, its room and the number lie in a `TCITEMW`, and its size.
fn layout(p: &Process) -> (u64, u64, u64, u64) {
    if p.win32.is_some() { (12, 16, 24, 28) } else { (16, 24, 32, 40) }
}

/// `TCM_INSERTITEMW` and `TCM_SETITEMW`.
fn store(p: &mut Process, handle: u64, at: u64, item: u64, insert: bool) -> u64 {
    let (text_at, _, param_at, size) = layout(p);
    if !p.accessible(item, size, false) {
        return if insert { FAILED } else { 0 };
    }
    let mask = p.peek32(item);
    let text = (mask & TCIF_TEXT != 0).then(|| {
        let address = p.field_pointer(item + text_at);
        p.wide_cut(address, 128).unwrap_or_default()
    });
    let param = (mask & TCIF_PARAM != 0).then(|| match p.win32 {
        Some(_) => u64::from(p.peek32(item + param_at)),
        None => p.peek64(item + param_at),
    });
    let at = at as u32 as usize;
    let done = common::control(handle, |child| {
        if insert {
            if child.items.len() >= TABS {
                return None;
            }
            let at = at.min(child.items.len());
            child.items.insert(at, text.unwrap_or_default());
            child.common.params.insert(at, param.unwrap_or(0));
            child.common.pending = None;
            child.selected = Some(child.selected.map_or(0, |s| s + usize::from(s >= at)));
            return Some(at as u64);
        }
        if let Some(text) = text {
            *child.items.get_mut(at)? = text;
        }
        if let Some(param) = param {
            *child.common.params.get_mut(at)? = param;
        }
        (at < child.items.len()).then_some(1)
    });
    done.flatten().unwrap_or(if insert { FAILED } else { 0 })
}

/// `TCM_GETITEMW`
fn fetch(p: &mut Process, handle: u64, at: u64, item: u64) -> u64 {
    let (text_at, room_at, param_at, size) = layout(p);
    if !p.accessible(item, size, true) {
        return 0;
    }
    let at = at as u32 as usize;
    let found = common::control(handle, |child| {
        Some((child.items.get(at)?.clone(), child.common.params.get(at).copied().unwrap_or(0)))
    });
    let Some((text, param)) = found.flatten() else { return 0 };
    let mask = p.peek32(item);
    if mask & TCIF_TEXT != 0 {
        let (address, room) = (p.field_pointer(item + text_at), p.peek32(item + room_at));
        p.put_cut(address, room.into(), &text);
    }
    if mask & TCIF_PARAM != 0 {
        match p.win32 {
            Some(_) => p.store_dword(item + param_at, param as u32),
            None => p.store_qword(item + param_at, param),
        }
    }
    1
}

/// `TCM_ADJUSTRECT`: from the control's rectangle to the page's, or back when `larger`.
fn adjust(p: &mut Process, larger: bool, rect: u64) -> u64 {
    if !p.accessible(rect, 16, true) {
        return 0;
    }
    let sign = if larger { -1 } else { 1 };
    for (n, by) in [BORDER, STRIP + 2, -BORDER, -BORDER].into_iter().enumerate() {
        let at = rect + n as u64 * 4;
        let value = (p.peek32(at) as i32).wrapping_add(sign * by);
        p.store_dword(at, value as u32);
    }
    0
}

pub(super) fn message(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    match message {
        // TCM_GETITEMW, TCM_SETITEMW, TCM_INSERTITEMW, TCM_ADJUSTRECT
        0x133C => fetch(p, handle, wparam, lparam),
        0x133D => store(p, handle, wparam, lparam, false),
        0x133E => store(p, handle, wparam, lparam, true),
        0x1328 => adjust(p, wparam != 0, lparam),
        _ => common::control(handle, |child| {
            let count = child.items.len();
            let chosen = |s: Option<usize>| s.map_or(FAILED, |at| at as u64);
            let at = wparam as u32 as usize;
            match message {
                // TCM_GETITEMCOUNT, TCM_GETCURSEL
                0x1304 => count as u64,
                0x130B => chosen(child.selected),
                // TCM_SETCURSEL: the tab that was chosen before
                0x130C if at < count => {
                    child.common.pending = None;
                    chosen(child.selected.replace(at))
                }
                0x130C => FAILED,
                // TCM_DELETEITEM
                0x1308 if at < count => {
                    child.items.remove(at);
                    child.common.params.remove(at);
                    child.common.pending = None;
                    child.selected = child.selected.filter(|&s| s != at).map(|s| s - usize::from(s > at));
                    1
                }
                // TCM_DELETEALLITEMS
                0x1309 => {
                    child.items.clear();
                    child.common.params.clear();
                    child.common.pending = None;
                    child.selected = None;
                    1
                }
                _ => 0,
            }
        })
        .unwrap_or(0),
    }
}
