//! Scroll bars: those of a window (`WS_HSCROLL`, `WS_VSCROLL`, at the edges of its surface) and the `SCROLLBAR`
//! control. The program owns the position: the bar sends `WM_HSCROLL` or `WM_VSCROLL` and shows what
//! `SetScrollInfo` says afterwards; only a dragged thumb follows the pointer by itself.

use super::draw::{Canvas, Rect};
use super::native::{Native, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
use super::native_children::Child;
use crate::text;

pub const SCROLL: u8 = 10;
/// How wide a vertical bar is, and how high a horizontal one.
pub const WIDTH: i32 = 17;
const WM_HSCROLL: u32 = 0x0114;
const WM_VSCROLL: u32 = 0x0115;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONUP: u32 = 0x0208;
/// MK_LBUTTON, MK_RBUTTON and MK_MBUTTON
const MK_BUTTONS: u64 = 0x13;
const SB_LINEUP: u64 = 0;
const SB_LINEDOWN: u64 = 1;
const SB_PAGEUP: u64 = 2;
const SB_PAGEDOWN: u64 = 3;
const SB_THUMBPOSITION: u64 = 4;
const SB_THUMBTRACK: u64 = 5;
const SB_TOP: u64 = 6;
const SB_BOTTOM: u64 = 7;
const SB_ENDSCROLL: u64 = 8;
/// `Ext::held` and `Drag::bar` are 0 and 1 for the window's bars, and from this on a control's index.
pub const CONTROLS: usize = 2;

#[derive(Clone, Copy)]
pub struct Bar {
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub position: i32,
    /// Where the thumb was dragged to (`SIF_TRACKPOS`).
    pub track: Option<i32>,
}

impl Default for Bar {
    fn default() -> Bar {
        Bar { min: 0, max: 100, page: 0, position: 0, track: None }
    }
}

impl Bar {
    /// The last position the thumb reaches.
    pub fn last(&self) -> i32 {
        let page = i64::from(self.page.max(1)) - 1;
        (i64::from(self.max) - page).max(self.min.into()) as i32
    }

    /// Keeps page and position within the range.
    pub fn settle(&mut self) {
        let span = (i64::from(self.max) - i64::from(self.min) + 1).clamp(0, u32::MAX.into());
        self.page = self.page.min(span as u32);
        self.position = self.position.clamp(self.min, self.last());
    }

    /// The length of the arrows and, if there is something to scroll, start and length of the thumb, on a bar of
    /// `length` pixels.
    fn layout(&self, length: i32) -> (i32, Option<(i32, i32)>) {
        let arrow = WIDTH.min(length / 2).max(0);
        let room = i64::from((length - 2 * arrow).max(0));
        let span = i64::from(self.max) - i64::from(self.min) + 1;
        let travel = i64::from(self.last()) - i64::from(self.min);
        let size = if self.page == 0 { i64::from(WIDTH) } else { (room * i64::from(self.page) / span.max(1)).max(8) };
        if travel <= 0 || size >= room {
            return (arrow, None);
        }
        let at = i64::from(self.track.unwrap_or(self.position).clamp(self.min, self.last())) - i64::from(self.min);
        (arrow, Some((arrow + ((room - size) * at / travel) as i32, size as i32)))
    }

    /// The position of a thumb that starts at `start`.
    fn position_at(&self, length: i32, start: i32) -> i32 {
        let (arrow, Some((_, size))) = self.layout(length) else { return self.position };
        let room = i64::from((length - 2 * arrow - size).max(1));
        let travel = i64::from(self.last()) - i64::from(self.min);
        let offset = i64::from(start - arrow).clamp(0, room);
        (i64::from(self.min) + (travel * offset + room / 2) / room) as i32
    }
}

#[derive(Clone, Copy)]
pub struct Drag {
    bar: usize,
    /// The pointer's place within the thumb.
    grab: i32,
}

/// Where bar `bar` lies (x, y, width, height), whether it is vertical, and its state.
fn place(w: &Native, bar: usize) -> Option<((i32, i32, i32, i32), bool, Bar)> {
    if bar >= CONTROLS {
        let child = w.children.get(bar - CONTROLS).filter(|c| c.kind == SCROLL)?;
        return Some((child.rect, child.common.vertical, child.common.bar));
    }
    let state = w.ext.bars[bar]?;
    let (width, height) = w.client();
    let rect = if bar == 1 { (width, 0, WIDTH, height) } else { (0, height, width, WIDTH) };
    Some((rect, bar == 1, state))
}

fn set_track(w: &mut Native, bar: usize, track: i32) {
    if bar >= CONTROLS {
        if let Some(child) = w.children.get_mut(bar - CONTROLS) {
            child.common.bar.track = Some(track);
        }
    } else if let Some(state) = &mut w.ext.bars[bar] {
        state.track = Some(track);
    }
}

/// What the program changes of a bar. A thumb in the pointer's hand stays where it is.
pub fn change(w: &mut Native, bar: usize, act: impl FnOnce(&mut Bar)) {
    let held = w.ext.drag.is_some_and(|drag| drag.bar == bar);
    let state = match bar.checked_sub(CONTROLS) {
        Some(index) => w.children.get_mut(index).map(|c| &mut c.common.bar),
        None => w.ext.bars[bar].as_mut(),
    };
    if let Some(state) = state {
        let track = state.track.filter(|_| held);
        state.track = None;
        act(state);
        state.settle();
        state.track = track;
    }
}

/// `WM_HSCROLL` or `WM_VSCROLL` of this bar with `code` and, for the thumb, its position.
fn send(w: &mut Native, bar: usize, code: u64, position: i32) {
    let Some((_, vertical, _)) = place(w, bar) else { return };
    let from = bar.checked_sub(CONTROLS).and_then(|i| w.children.get(i)).map_or(0, |c| c.handle);
    let message = if vertical { WM_VSCROLL } else { WM_HSCROLL };
    let wparam = code | u64::from(position as u16) << 16;
    // only the newest place of a dragged thumb counts
    if code == SB_THUMBTRACK
        && let Some(last) = w.events.back_mut()
        && last.message == message
        && last.lparam == from
        && last.wparam & 0xFFFF == SB_THUMBTRACK
    {
        last.wparam = wparam;
        return;
    }
    w.push(message, wparam, from);
}

fn down(w: &mut Native, bar: usize, x: i32, y: i32) {
    let Some(((left, top, width, height), vertical, state)) = place(w, bar) else { return };
    let (at, length) = if vertical { (y - top, height) } else { (x - left, width) };
    let (arrow, thumb) = state.layout(length);
    if bar >= CONTROLS {
        super::native_focus::set(w, Some(bar - CONTROLS));
    }
    let code = if at < arrow {
        SB_LINEUP
    } else if at >= length - arrow {
        SB_LINEDOWN
    } else {
        match thumb {
            Some((start, _)) if at < start => SB_PAGEUP,
            Some((start, size)) if at >= start + size => SB_PAGEDOWN,
            Some((start, _)) => {
                w.ext.drag = Some(Drag { bar, grab: at - start });
                set_track(w, bar, state.position);
                return;
            }
            None => return,
        }
    };
    send(w, bar, code, 0);
    w.ext.held = Some(bar);
}

/// The mouse on a scroll bar; true if it is used up.
pub fn mouse(w: &mut Native, message: u32, keys: u64, x: i32, y: i32) -> bool {
    // what follows a press on a bar stays the bar's, wherever the pointer goes, until that button is up
    let held = w.ext.captured;
    // a button-up message follows its button-down in the numbering
    let released = held != 0 && is_release(message) && button(message - 1) == held;
    let moved = message == WM_MOUSEMOVE && keys & held != 0;
    let gone = message == WM_MOUSEMOVE && keys & held == 0;
    if released || gone || button(message) == held {
        w.ext.captured = 0;
    }
    let used = act(w, message, keys, x, y);
    used || released || moved
}

/// The `MK_` bit of the button a press message is about, 0 for other messages.
fn button(message: u32) -> u64 {
    match message {
        WM_LBUTTONDOWN => 1,
        WM_RBUTTONDOWN => 2,
        WM_MBUTTONDOWN => 0x10,
        _ => 0,
    }
}

/// Is it a button-up message?
fn is_release(message: u32) -> bool {
    [WM_LBUTTONUP, WM_RBUTTONUP, WM_MBUTTONUP].contains(&message)
}

/// The scroll bar control at (x, y), also a disabled one.
fn bar_at(w: &Native, x: i32, y: i32) -> Option<usize> {
    w.children.iter().position(|c| {
        let (left, top, width, height) = c.rect;
        c.kind == SCROLL && !c.common.hidden && x >= left && y >= top && x < left + width && y < top + height
    })
}

fn act(w: &mut Native, message: u32, keys: u64, x: i32, y: i32) -> bool {
    if let Some(Drag { bar, grab }) = w.ext.drag {
        let released = message == WM_LBUTTONUP || (message == WM_MOUSEMOVE && keys & 1 == 0);
        if let Some(((left, top, width, height), vertical, state)) = place(w, bar) {
            let (at, length) = if vertical { (y - top, height) } else { (x - left, width) };
            let position = state.position_at(length, at - grab);
            set_track(w, bar, position);
            if released {
                send(w, bar, SB_THUMBPOSITION, position);
                send(w, bar, SB_ENDSCROLL, 0);
            } else {
                send(w, bar, SB_THUMBTRACK, position);
            }
        }
        if released || place(w, bar).is_none() {
            w.ext.drag = None;
        }
        return true;
    }
    // an arrow is held until the release, which the window may not get: a move without the button or the next press
    // shows that it was let go
    let released = message == WM_LBUTTONUP;
    let missed = message == WM_LBUTTONDOWN || (message == WM_MOUSEMOVE && keys & 1 == 0);
    if (released || missed)
        && let Some(bar) = w.ext.held.take()
    {
        send(w, bar, SB_ENDSCROLL, 0);
        if released {
            return true;
        }
    }
    let (width, height) = w.client();
    let on_window_bar = (x >= width && w.ext.bars[1].is_some()) || (y >= height && w.ext.bars[0].is_some());
    if on_window_bar {
        if message == WM_LBUTTONDOWN && !(x >= width && y >= height) {
            down(w, usize::from(x >= width && w.ext.bars[1].is_some()), x, y);
        }
        // presses and a pointer that only passes are the bar's; a release, or a drag, of a press elsewhere is not
        let pressed = button(message) != 0;
        if pressed {
            w.ext.captured = button(message);
        }
        return pressed || (message == WM_MOUSEMOVE && keys & MK_BUTTONS == 0);
    }
    match bar_at(w, x, y) {
        Some(index) if message == WM_LBUTTONDOWN => {
            w.ext.captured = button(message);
            if w.children[index].enabled {
                down(w, CONTROLS + index, x, y);
            }
        }
        _ => return false,
    }
    true
}

/// A key for the scroll bar control with the focus.
pub(super) fn key(w: &mut Native, index: usize, c: char) -> bool {
    let vertical = w.children.get(index).is_some_and(|c| c.common.vertical);
    let code = match c {
        text::UP if vertical => SB_LINEUP,
        text::DOWN if vertical => SB_LINEDOWN,
        text::LEFT if !vertical => SB_LINEUP,
        text::RIGHT if !vertical => SB_LINEDOWN,
        text::PAGE_UP => SB_PAGEUP,
        text::PAGE_DOWN => SB_PAGEDOWN,
        text::HOME => SB_TOP,
        text::END => SB_BOTTOM,
        _ => return false,
    };
    send(w, CONTROLS + index, code, 0);
    send(w, CONTROLS + index, SB_ENDSCROLL, 0);
    true
}

fn triangle(canvas: &mut Canvas, r: Rect, vertical: bool, forward: bool, ink: u32) {
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    for row in 0..4 {
        let half = if forward { 3 - row } else { row };
        let line = if vertical {
            Rect::new(cx - half, cy - 2 + row, 2 * half + 1, 1)
        } else {
            Rect::new(cx - 2 + row, cy - half, 1, 2 * half + 1)
        };
        canvas.fill(line, ink);
    }
}

fn draw_bar(canvas: &mut Canvas, r: Rect, vertical: bool, bar: &Bar, enabled: bool) {
    let length = if vertical { r.h } else { r.w };
    let part = |from: i32, size: i32| {
        if vertical { Rect::new(r.x, r.y + from, r.w, size) } else { Rect::new(r.x + from, r.y, size, r.h) }
    };
    let (arrow, thumb) = bar.layout(length);
    canvas.fill(r, 0xE0E0E0);
    for (from, forward) in [(0, false), (length - arrow, true)] {
        let button = part(from, arrow);
        canvas.fill(button, 0xC8C8C8);
        canvas.frame(button, 0x808080);
        triangle(canvas, button, vertical, forward, if enabled && thumb.is_some() { 0 } else { 0x909090 });
    }
    if let Some((start, size)) = thumb.filter(|_| enabled) {
        canvas.fill(part(start, size), 0xB0B0B0);
        canvas.frame(part(start, size), 0x505050);
    }
}

/// A `SCROLLBAR` control.
pub(super) fn draw(canvas: &mut Canvas, r: Rect, child: &Child) {
    draw_bar(canvas, r, child.common.vertical, &child.common.bar, child.enabled);
}

/// The window's own bars and the corner between them.
pub(super) fn draw_window(canvas: &mut Canvas, content: Rect, id: u32) {
    let found = super::native::peek(id, |w| (w.ext.bars, w.client()));
    let Some((bars, (width, height))) = found else { return };
    let (x, y) = (content.x, content.y);
    if let Some(bar) = &bars[0] {
        draw_bar(canvas, Rect::new(x, y + height, width, WIDTH), false, bar, true);
    }
    if let Some(bar) = &bars[1] {
        draw_bar(canvas, Rect::new(x + width, y, WIDTH, height), true, bar, true);
    }
    if bars.iter().all(Option::is_some) {
        canvas.fill(Rect::new(x + width, y + height, WIDTH, WIDTH), 0xC0C0C0);
    }
}
