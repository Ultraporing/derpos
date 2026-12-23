//! Where a program window lies and how big it is, as programs see it (`GetWindowRect`), kept in step with the
//! desktop's frame: what a program moves or resizes the desktop follows, what the user drags or resizes the program
//! is told (`WM_MOVE`, `WM_SIZE`).

use super::native::{self, Native, WM_SIZE};
use alloc::vec::Vec;

pub const WM_MOVE: u32 = 0x0003;
/// WS_THICKFRAME: the user can resize the window.
pub const THICK_FRAME: u32 = 0x4_0000;
/// Sides of a program window's client area.
const MIN_SIDE: i32 = 16;
const MAX_SIDE: i32 = 4096;

#[derive(Clone, Copy, Default)]
pub struct Place {
    pub style: u32,
    /// The client area's place on the screen.
    pub x: i32,
    pub y: i32,
    /// The program moved or resized the window: the desktop has to follow.
    pub moved: bool,
    /// Where the desktop's frame had the client area last; another place means the user dragged the window.
    pub shown: Option<(i32, i32)>,
    pub minimised: bool,
    /// The program asked to be minimised (true) or restored: the desktop has to follow.
    pub request: Option<bool>,
}

/// What the frame adds to this window, its menu bar included.
pub fn frame(w: &Native) -> (i32, i32) {
    let (border, top) = insets(w.place.style);
    (border, top + if w.menu != 0 { super::native_menu::BAR } else { 0 })
}

/// `SetMenu`: as on Windows the window keeps its size, the client area gives way to the bar or takes its place.
pub fn set_menu(id: u32, menu: u64) {
    let Some((before, width, height)) = native::peek(id, |w| (w.menu, w.width, w.height)) else { return };
    let change = match (before != 0, menu != 0) {
        (false, true) => super::native_menu::BAR,
        (true, false) => -super::native_menu::BAR,
        _ => 0,
    };
    native::with(id, |w| w.menu = menu);
    if change != 0 && resize(id, width, height - change) {
        native::with(id, |w| {
            w.place.y += change;
            w.place.moved = true;
        });
        let (width, height) = native::peek(id, |w| (w.width, w.height)).unwrap_or((0, 0));
        native::post_latest(id, WM_SIZE, 0, lparam_pair(width, height));
    }
}

/// Tells the program that its window was minimised or is back.
pub fn set_minimised(id: u32, minimised: bool, maximised: bool) {
    let changed = native::with(id, |w| core::mem::replace(&mut w.place.minimised, minimised) != minimised);
    if changed != Some(true) {
        return;
    }
    let (width, height) = native::peek(id, |w| (w.width, w.height)).unwrap_or((0, 0));
    let (kind, size) = match (minimised, maximised) {
        (true, _) => (1, 0),
        (false, true) => (2, lparam_pair(width, height)),
        (false, false) => (0, lparam_pair(width, height)),
    };
    native::post(id, WM_SIZE, kind, size);
}

/// What the frame of a window of this style adds: (left, right and bottom) and top, as `AdjustWindowRect` says.
pub fn insets(style: u32) -> (i32, i32) {
    let caption = style & 0xC0_0000 == 0xC0_0000;
    match () {
        _ if caption && style & THICK_FRAME != 0 => (8, 31),
        _ if caption => (3, 26),
        _ if style & 0x80_0000 != 0 => (1, 1),
        _ => (0, 0),
    }
}

/// An overlapped window (neither popup nor child) has a caption whether it asks for one or not.
pub fn effective(style: u32) -> u32 {
    if style & 0xC000_0000 == 0 { style | 0xC0_0000 } else { style }
}

pub fn lparam_pair(low: i32, high: i32) -> u64 {
    (high as u64 & 0xFFFF) << 16 | (low as u64 & 0xFFFF)
}

/// The position of the window's client area on the screen.
pub fn origin(id: u32) -> (i32, i32) {
    native::peek(id, |w| (w.place.x, w.place.y)).unwrap_or((0, 0))
}

/// Gives the window's surface a new size, keeping what was drawn; false when there is no memory for it.
pub fn resize(id: u32, width: i32, height: i32) -> bool {
    let (width, height) = (width.clamp(MIN_SIDE, MAX_SIDE), height.clamp(MIN_SIDE, MAX_SIDE));
    let Some((owner, old, color)) = native::peek(id, |w| (w.owner, (w.width, w.height), w.background)) else {
        return false;
    };
    if old == (width, height) {
        return true;
    }
    let size = (width * height) as usize;
    let Some(mut pixels) = native::replacement(owner, (old.0 * old.1) as usize, size, color.unwrap_or(0xFFFFFF)) else {
        return false;
    };
    native::with(id, |w| {
        copy_picture(w, &mut pixels, width, height);
        (w.pixels, w.width, w.height) = (pixels, width, height);
        (w.paint, w.erase) = (true, true);
    })
    .is_some()
}

fn copy_picture(w: &Native, to: &mut Vec<u32>, width: i32, height: i32) {
    let shared = w.width.min(width).max(0) as usize;
    for y in 0..w.height.min(height).max(0) as usize {
        let (from, at) = (y * w.width as usize, y * width as usize);
        to[at..at + shared].copy_from_slice(&w.pixels[from..from + shared]);
    }
}

/// The user resized (or maximised) the window to a client area of this size: the program hears of it.
pub fn user_size(id: u32, width: i32, height: i32, maximised: bool) {
    let before = native::peek(id, |w| (w.width, w.height));
    if before.is_none() || !resize(id, width, height) || before == native::peek(id, |w| (w.width, w.height)) {
        return;
    }
    let (width, height) = native::peek(id, |w| (w.width, w.height)).unwrap_or((0, 0));
    native::post_latest(id, WM_SIZE, if maximised { 2 } else { 0 }, lparam_pair(width, height));
}

/// The desktop shows the client area at `at`. If the program moved the window, the answer is the client rectangle
/// (x, y, width, height) the frame has to take; if the user dragged it, the program is told.
pub fn sync(id: u32, at: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (moved, shown) = native::peek(id, |w| (w.place.moved, w.place.shown))?;
    if moved {
        return native::with(id, |w| {
            w.place.moved = false;
            (w.place.x, w.place.y, w.width, w.height)
        });
    }
    if shown != Some(at) {
        let dragged = shown.is_some();
        native::with(id, |w| {
            w.place.shown = Some(at);
            if dragged {
                (w.place.x, w.place.y) = at;
            }
        });
        if dragged {
            native::post_latest(id, WM_MOVE, 0, lparam_pair(at.0, at.1));
        }
    }
    None
}

/// The desktop took the place of a program's move: what it shows now is no drag.
pub fn followed(id: u32, at: (i32, i32)) {
    native::with(id, |w| w.place.shown = Some(at));
}
