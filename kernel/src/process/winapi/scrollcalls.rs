//! `SetScrollInfo`, `GetScrollInfo` and the older position and range functions, for the bars of a window and for
//! scroll bar controls (gui/native_scroll.rs).

use super::*;
use crate::gui::native;
use crate::gui::native_common as common;
use crate::gui::native_place::lparam_pair;
use crate::gui::native_scroll::{Bar, SCROLL};

const SB_CTL: u32 = 2;
const SB_BOTH: u32 = 3;
const SIF_RANGE: u32 = 1;
const SIF_PAGE: u32 = 2;
const SIF_POS: u32 = 4;
const SIF_TRACKPOS: u32 = 0x10;
/// Size of a `SCROLLINFO` with and without `nTrackPos`.
const INFO: u64 = 28;
const INFO_OLD: u32 = 24;

enum Target {
    Window(u32, usize),
    Control(u64),
}

fn target(p: &Process, handle: u64, which: u32) -> Option<Target> {
    if which == SB_CTL {
        let handle = control_of(p, handle)?;
        return (common::control(handle, |c| c.kind) == Some(SCROLL)).then_some(Target::Control(handle));
    }
    Some(Target::Window(window_of(p, handle)?, (which < 2).then_some(which as usize)?))
}

fn read(target: &Target) -> Option<Bar> {
    match *target {
        Target::Control(handle) => common::control(handle, |c| c.common.bar),
        Target::Window(id, bar) => native::peek(id, |w| w.ext.bars[bar]).flatten(),
    }
}

/// A window's client area changed with its bars: the program hears its size and paints again.
fn resized(id: u32) {
    let size = native::with(id, |w| {
        (w.paint, w.erase) = (true, true);
        w.client()
    });
    if let Some((width, height)) = size {
        native::post_latest(id, native::WM_SIZE, 0, lparam_pair(width, height));
    }
}

/// Shows or hides a bar of a window.
fn show(id: u32, bar: usize, show: bool) {
    let changed = native::with(id, |w| {
        let changed = w.ext.bars[bar].is_some() != show;
        if changed {
            w.ext.bars[bar] = show.then(Bar::default);
        }
        changed
    });
    if changed == Some(true) {
        resized(id);
    }
}

/// Changes the bar; a window's bar is shown by it.
fn change(target: &Target, act: impl FnOnce(&mut Bar)) {
    let apply = |bar: &mut Bar| {
        bar.track = None;
        act(bar);
        bar.settle();
    };
    match *target {
        Target::Control(handle) => {
            common::control(handle, |c| apply(&mut c.common.bar));
        }
        Target::Window(id, bar) => {
            show(id, bar, true);
            native::with(id, |w| {
                // a thumb in the pointer's hand stays where it is
                let held = w.ext.drag.is_some();
                if let Some(state) = &mut w.ext.bars[bar] {
                    let track = state.track.filter(|_| held);
                    apply(state);
                    state.track = track;
                }
            });
        }
    }
}

fn set_info(p: &mut Process, target: &Target, info: u64) -> u64 {
    if !p.accessible(info, 4, false) {
        return 0;
    }
    let size = p.peek32(info);
    if !(INFO_OLD..=INFO as u32).contains(&size) || !p.accessible(info, size.into(), false) {
        return 0;
    }
    let [mask, min, max, page, position] = [4, 8, 12, 16, 20].map(|o| p.peek32(info + o));
    change(target, |bar| {
        if mask & SIF_RANGE != 0 {
            (bar.min, bar.max) = (min as i32, max as i32);
        }
        if mask & SIF_PAGE != 0 {
            bar.page = page;
        }
        if mask & SIF_POS != 0 {
            bar.position = position as i32;
        }
    });
    read(target).map_or(0, |b| b.position as u32 as u64)
}

fn get_info(p: &mut Process, target: &Target, info: u64) -> u64 {
    let Some(bar) = read(target) else { return 0 };
    if !p.accessible(info, 8, true) {
        return 0;
    }
    let (size, mask) = (p.peek32(info), p.peek32(info + 4));
    if !(INFO_OLD..=INFO as u32).contains(&size) || !p.accessible(info, size.into(), true) {
        return 0;
    }
    let track = bar.track.unwrap_or(bar.position);
    for (wanted, offset, value) in [
        (SIF_RANGE, 8, bar.min as u32),
        (SIF_RANGE, 12, bar.max as u32),
        (SIF_PAGE, 16, bar.page),
        (SIF_POS, 20, bar.position as u32),
        (SIF_TRACKPOS, 24, track as u32),
    ] {
        if mask & wanted != 0 && offset + 4 <= u64::from(size) {
            p.store_dword(info + offset, value);
        }
    }
    1
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let which = a[1] as u32;
    let found = |p: &Process| target(p, a[0], which);
    let result = match name {
        "SetScrollInfo" => found(p).map_or(0, |t| set_info(p, &t, a[2])),
        "GetScrollInfo" => found(p).map_or(0, |t| get_info(p, &t, a[2])),
        "SetScrollPos" => found(p).map_or(0, |t| {
            let before = read(&t).map_or(0, |b| b.position);
            change(&t, |bar| bar.position = a[2] as i32);
            before as u32 as u64
        }),
        "GetScrollPos" => found(p).and_then(|t| read(&t)).map_or(0, |b| b.position as u32 as u64),
        // SetScrollRange(window, bar, min, max, redraw): an empty range takes a window's bar away
        "SetScrollRange" => {
            let _redraw = p.stack_argument(rsp, 0);
            let (min, max) = (a[2] as i32, a[3] as i32);
            found(p).map_or(0, |t| {
                match t {
                    Target::Window(id, bar) if min == max => show(id, bar, false),
                    _ => change(&t, |b| (b.min, b.max) = (min, max)),
                }
                1
            })
        }
        "GetScrollRange" => found(p).and_then(|t| read(&t)).map_or(0, |b| {
            p.store_dword(a[2], b.min as u32);
            p.store_dword(a[3], b.max as u32);
            1
        }),
        "ShowScrollBar" => {
            let shown = a[2] as u32 != 0;
            match (window_of(p, a[0]), which) {
                _ if which == SB_CTL => control_of(p, a[0]).map_or(0, |handle| {
                    crate::gui::native_children::show_child(handle, shown);
                    1
                }),
                (Some(id), 0 | 1) => {
                    show(id, which as usize, shown);
                    1
                }
                (Some(id), SB_BOTH) => {
                    show(id, 0, shown);
                    show(id, 1, shown);
                    1
                }
                _ => 0,
            }
        }
        _ => return Done::Next,
    };
    Done::Return(result)
}
