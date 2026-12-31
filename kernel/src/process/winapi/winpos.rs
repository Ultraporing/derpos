//! Where windows lie (`GetWindowRect`, `ClientToScreen`, the pointer's place) and how programs move, resize and show
//! them (`SetWindowPos`, `MoveWindow`, `ShowWindow`), with `WM_MOVE` and `WM_SIZE` sent to the window procedure.

use super::user32x::rect_words;
use super::*;
use crate::gui::native::{self, near};
use crate::gui::native_place::{self as place, WM_MOVE};
use crate::gui::{native_children, native_common};

/// SW_SHOWMINIMIZED, SW_MINIMIZE, SW_SHOWMINNOACTIVE, SW_FORCEMINIMIZE
const MINIMISING: [u32; 4] = [2, 6, 7, 11];
const SWP_NOSIZE: u64 = 1;
const SWP_NOMOVE: u64 = 2;
const SWP_SHOWWINDOW: u64 = 0x40;
const ERROR_INVALID_WINDOW: u32 = 1400;
/// Points `MapWindowPoints` takes at once.
const POINTS: u64 = 4096;

type Messages = Vec<(u64, [u64; 4])>;

fn size_message(wndproc: u64, hwnd: u64, id: u32) -> (u64, [u64; 4]) {
    let (width, height) = native::peek(id, |w| w.client()).unwrap_or((0, 0));
    (wndproc, [hwnd, native::WM_SIZE as u64, 0, place::lparam_pair(width, height)])
}

fn move_message(wndproc: u64, hwnd: u64, id: u32) -> (u64, [u64; 4]) {
    let (x, y) = place::origin(id);
    (wndproc, [hwnd, WM_MOVE as u64, 0, place::lparam_pair(x, y)])
}

/// The messages of the first time a window is shown; none after that.
pub(super) fn first_show(id: u32, hwnd: u64) -> Messages {
    let shown = native::with(id, |w| (core::mem::replace(&mut w.shown, true), w.wndproc));
    match shown {
        Some((false, wndproc)) => alloc::vec![size_message(wndproc, hwnd, id), move_message(wndproc, hwnd, id)],
        _ => Vec::new(),
    }
}

/// The outer rectangle: left, top, width, height.
fn outer(id: u32) -> Option<(i32, i32, i32, i32)> {
    native::peek(id, |w| {
        let (border, top) = place::frame(w);
        (w.place.x - border, w.place.y - top, w.width + 2 * border, w.height + top + border)
    })
}

/// `SetWindowPos(window, after, x, y, width, height, flags)`; the order of the windows is left as it is.
fn set_pos(p: &mut Process, rsp: u64, hwnd: u64, [x, y, width, height]: [i32; 4], flags: u64) -> Done {
    if let Some(handle) = control_of(p, hwnd) {
        let (x, y) = ((flags & SWP_NOMOVE == 0).then_some((x, y)), flags & SWP_NOSIZE == 0);
        native::set_child_rect(handle, x, y.then_some((width, height)));
        // SWP_SHOWWINDOW, SWP_HIDEWINDOW
        if flags & (SWP_SHOWWINDOW | 0x80) != 0 {
            native_children::show_child(handle, flags & SWP_SHOWWINDOW != 0);
        }
        return Done::Return(1);
    }
    let Some(id) = window_of(p, hwnd) else {
        p.set_error(ERROR_INVALID_WINDOW);
        return Done::Return(0);
    };
    let Some(before) = outer(id) else { return Done::Return(0) };
    let Some(((border, top), wndproc, client)) =
        native::peek(id, |w| (place::frame(w), w.wndproc, (w.width, w.height)))
    else {
        return Done::Return(0);
    };
    let (left, up) = if flags & SWP_NOMOVE == 0 { (near(x), near(y)) } else { (before.0, before.1) };
    let (wide, high) = if flags & SWP_NOSIZE == 0 { (near(width), near(height)) } else { (before.2, before.3) };
    if flags & SWP_NOSIZE == 0 && !place::resize(id, wide - 2 * border, high - top - border) {
        return Done::Return(0);
    }
    let old = place::origin(id);
    let new = (left + border, up + top);
    let resized = native::peek(id, |w| (w.width, w.height) != client) == Some(true);
    native::with(id, |w| {
        (w.place.x, w.place.y) = new;
        w.place.moved |= old != new || resized;
    });
    let mut messages = Messages::new();
    if flags & SWP_SHOWWINDOW != 0 {
        messages = first_show(id, hwnd);
    }
    if messages.is_empty() {
        if old != new {
            messages.push(move_message(wndproc, hwnd, id));
        }
        if resized {
            messages.push(size_message(wndproc, hwnd, id));
        }
    }
    match messages.is_empty() {
        true => Done::Return(1),
        false => p.call_chain(rsp, &messages, Some(1)),
    }
}

/// The screen position of a window's client area; 0 and the desktop window are the screen itself.
fn client_origin(p: &Process, hwnd: u64) -> Option<(i32, i32)> {
    match hwnd {
        0 | 1 => Some((0, 0)),
        _ => window_of(p, hwnd).map(place::origin),
    }
}

/// Minimised, or about to be: the desktop follows the program a moment later.
fn iconic(id: u32) -> bool {
    native::peek(id, |w| w.place.request.unwrap_or(w.place.minimised)) == Some(true)
}

fn shift(p: &mut Process, address: u64, by: (i32, i32)) -> bool {
    if !p.accessible(address, 8, true) {
        return false;
    }
    let (x, y) = (p.peek32(address) as i32, p.peek32(address + 4) as i32);
    rect_words(p, address, &[x.wrapping_add(by.0), y.wrapping_add(by.1)])
}

/// The pointer of the program on the screen: where it was last seen in a window of the process.
fn pointer(p: &Process) -> (i32, i32) {
    let mut at = (0, 0);
    native::of_process(p.id as u32, |w| {
        if !w.hidden {
            at = (w.place.x + w.cursor.0, w.place.y + w.cursor.1);
        }
    });
    at
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        // ShowWindow(window, how): answers whether it was shown before
        "ShowWindow" if control_of(p, a[0]).is_some() => {
            Done::Return(native_children::show_child(a[0], a[1] as u32 != 0) as u64)
        }
        "ShowWindow" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let was = native::peek(id, |w| w.shown) == Some(true);
            let how = a[1] as u32;
            // SW_HIDE leaves the window: the desktop has no hidden windows
            if how != 0 && (MINIMISING.contains(&how) || iconic(id)) {
                native::with(id, |w| w.place.request = Some(MINIMISING.contains(&how)));
            }
            let messages = if how != 0 { first_show(id, a[0]) } else { Vec::new() };
            match messages.is_empty() {
                true => Done::Return(was as u64),
                false => p.call_chain(rsp, &messages, Some(was as u64)),
            }
        }
        "CloseWindow" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            native::with(id, |w| w.place.request = Some(true));
            Done::Return(1)
        }
        "IsIconic" => Done::Return(window_of(p, a[0]).is_some_and(iconic) as u64),
        "SetWindowPos" => {
            let [width, height, flags] = core::array::from_fn(|n| p.stack_argument(rsp, n as u64));
            set_pos(p, rsp, a[0], [a[2] as i32, a[3] as i32, width as i32, height as i32], flags)
        }
        // MoveWindow(window, x, y, width, height, repaint)
        "MoveWindow" => {
            let height = p.stack_argument(rsp, 0);
            set_pos(p, rsp, a[0], [a[1] as i32, a[2] as i32, a[3] as i32, height as i32], 0)
        }
        "GetClientRect" | "GetWindowRect" if control_of(p, a[0]).is_some() => {
            let id = ((a[0] - native::CHILD_BASE) / 256) as u32;
            let Some(rect) = native_common::control(a[0], |c| c.rect) else { return none };
            let (x, y, width, height) = rect;
            let (left, top) = match name {
                "GetClientRect" => (0, 0),
                _ => (place::origin(id).0 + x, place::origin(id).1 + y),
            };
            Done::Return(rect_words(p, a[1], &[left, top, left + width, top + height]) as u64)
        }
        "GetClientRect" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let Some((width, height)) = native::peek(id, |w| w.client()) else { return none };
            // a minimised window has no client area
            let (width, height) = if iconic(id) { (0, 0) } else { (width, height) };
            Done::Return(rect_words(p, a[1], &[0, 0, width, height]) as u64)
        }
        "GetWindowRect" => {
            let Some((x, y, width, height)) = window_of(p, a[0]).and_then(outer) else { return none };
            Done::Return(rect_words(p, a[1], &[x, y, x + width, y + height]) as u64)
        }
        "ClientToScreen" | "ScreenToClient" => {
            let Some((x, y)) = window_of(p, a[0]).map(place::origin) else {
                p.set_error(ERROR_INVALID_WINDOW);
                return none;
            };
            let by = if name == "ClientToScreen" { (x, y) } else { (-x, -y) };
            Done::Return(shift(p, a[1], by) as u64)
        }
        // MapWindowPoints(from, to, points, count): answers the shift, x in the low half
        "MapWindowPoints" => {
            let (Some(from), Some(to)) = (client_origin(p, a[0]), client_origin(p, a[1])) else {
                p.set_error(ERROR_INVALID_WINDOW);
                return none;
            };
            let by = (from.0 - to.0, from.1 - to.1);
            let count = a[3] & 0xFFFF_FFFF;
            if count > POINTS || !p.accessible(a[2], count * 8, true) {
                return none;
            }
            for n in 0..count {
                shift(p, a[2].wrapping_add(n * 8), by);
            }
            Done::Return(place::lparam_pair(by.0, by.1))
        }
        "GetCursorPos" => {
            let (x, y) = pointer(p);
            Done::Return(rect_words(p, a[0], &[x, y]) as u64)
        }
        "SetCursorPos" => {
            let (x, y) = (near(a[0] as i32), near(a[1] as i32));
            native::of_process(p.id as u32, |w| w.cursor = (x - w.place.x, y - w.place.y));
            Done::Return(1)
        }
        _ => Done::Next,
    }
}
