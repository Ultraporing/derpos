//! The tab control (`SysTabControl32`): a strip of captions above the frame of the page. The control draws only the
//! strip and the frame, so that the page's controls, which are its siblings, stay visible.

use super::draw::{Canvas, Rect};
use super::native::{Native, columns};
use super::native_children::Child;
use super::native_notify::{self as notify, NM_CLICK, Notify};
use crate::text;

pub const TAB: u8 = 11;
/// Height of the strip of captions.
pub const STRIP: i32 = 22;
/// Tabs one control may hold.
pub const TABS: usize = 32;
const TCN_SELCHANGE: i32 = -551;
const TCN_SELCHANGING: i32 = -552;

fn width(caption: &str) -> i32 {
    columns(caption.chars()).min(40) * 8 + 16
}

/// The tab at `x` from the control's left edge.
fn at(child: &Child, x: i32) -> Option<usize> {
    let mut left = 2;
    for (n, caption) in child.items.iter().enumerate() {
        left += width(caption);
        if x < left {
            return (x >= 2).then_some(n);
        }
    }
    None
}

/// The user picks tab `n`.
fn choose(w: &mut Native, index: usize, n: usize) {
    // a pick that is still queued counts; without room for both messages there is no pick
    let child = &w.children[index];
    if child.common.pending.or(child.selected) == Some(n) || w.events.len() > 254 {
        return;
    }
    w.children[index].common.pending = Some(n);
    // both are posted: the selection changes when the program takes the second, so that it still sees the old one
    // while it handles the first
    notify::send(w, index, TCN_SELCHANGING, Notify::default());
    notify::send(w, index, TCN_SELCHANGE, Notify { item: n as i32, ..Notify::default() });
}

/// The program takes a `WM_NOTIFY` out of its queue.
pub fn taken(notify: &Notify) {
    if notify.code == TCN_SELCHANGE {
        super::native_common::control(notify.from, |child| {
            let item = notify.item as usize;
            // nothing pending: the program has set the selection or changed the tabs since the pick
            if child.kind == TAB && child.common.pending.is_some() && item < child.items.len() {
                child.selected = Some(item);
                child.common.pending = child.common.pending.filter(|&p| p != item);
            }
        });
    }
}

pub(super) fn press(w: &mut Native, index: usize, x: i32) {
    super::native_focus::set(w, Some(index));
    let child = &w.children[index];
    if let Some(n) = at(child, x - child.rect.0) {
        notify::send(w, index, NM_CLICK, Notify::default());
        choose(w, index, n);
    }
}

pub(super) fn key(w: &mut Native, index: usize, c: char) -> bool {
    let child = &w.children[index];
    let (count, selected) = (child.items.len(), child.common.pending.or(child.selected));
    let to = match c {
        text::LEFT => selected.map_or(0, |n| n.saturating_sub(1)),
        text::RIGHT => selected.map_or(0, |n| n + 1),
        _ => return false,
    };
    if to < count {
        choose(w, index, to);
    }
    true
}

pub(super) fn draw(canvas: &mut Canvas, r: Rect, child: &Child) {
    let strip = STRIP.min(r.h);
    let mut left = r.x + 2;
    for (n, caption) in child.items.iter().enumerate() {
        let wide = width(caption).min(r.x + r.w - left);
        if wide <= 8 {
            break;
        }
        let selected = child.selected == Some(n);
        let lift = if selected { 0 } else { 2 };
        let tab = Rect::new(left, r.y + lift, wide, strip - lift);
        canvas.fill(tab, if selected { 0xF0F0F0 } else { 0xB0B0B0 });
        canvas.frame(tab, 0x606060);
        canvas.label(left + 8, r.y + 3 + lift / 2, caption, wide - 10, 0x000000);
        left += wide;
    }
    let (top, bottom, right) = (r.y + strip, r.y + r.h, r.x + r.w);
    for line in [
        Rect::new(r.x, top, r.w, 1),
        Rect::new(r.x, bottom - 1, r.w, 1),
        Rect::new(r.x, top, 1, bottom - top),
        Rect::new(right - 1, top, 1, bottom - top),
    ] {
        canvas.fill(line, 0x606060);
    }
}
