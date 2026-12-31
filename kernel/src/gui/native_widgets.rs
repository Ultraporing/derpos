//! How the desktop draws the controls of a program's window.

use super::draw::{Canvas, Rect};
use super::native_children::{BUTTON, CHECKBOX, Child, EDIT, GROUP, LIST_ROW, LISTBOX, RADIO};
use super::native_common::{COMBO, PROGRESS, STATUS};
use super::native_common_draw as common;
use super::native_dialog::split_mnemonic;
use super::native_listview::{self as listview, LISTVIEW};
use super::native_scroll::{self as scroll, SCROLL};
use super::native_tabs::{self as tabs, TAB};
use alloc::string::String;

fn edit(canvas: &mut Canvas, r: Rect, child: &Child, focused: bool) {
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, if focused { 0x2060C0 } else { 0x808080 });
    let shown = (r.w - 8) / 8;
    let skip = (child.text.chars().count() as i32 + focused as i32 - shown).max(0) as usize;
    let visible: String = child.text.chars().skip(skip).collect();
    canvas.label(r.x + 4, r.y + (r.h - 16).max(0) / 2, &visible, r.w - 8, ink(child));
    if focused {
        let caret = r.x + 4 + visible.chars().count() as i32 * 8;
        canvas.fill(Rect::new(caret, r.y + 3, 1, (r.h - 6).max(1)), 0x000000);
    }
}

/// A check box (square) or radio button (round).
fn tick(canvas: &mut Canvas, r: Rect, child: &Child, pressed: bool) {
    let b = Rect::new(r.x, r.y + (r.h - 13).max(0) / 2, 13, 13);
    canvas.fill(b, if pressed { 0xD0D0D0 } else { 0xFFFFFF });
    canvas.frame(b, 0x606060);
    if child.kind == RADIO {
        // the corners are cut off
        for (x, y) in [(0, 0), (10, 0), (0, 10), (10, 10)] {
            canvas.fill(Rect::new(b.x + x, b.y + y, 3, 3), 0xC0C0C0);
        }
    }
    if child.checked {
        canvas.fill(Rect::new(b.x + 4, b.y + 4, 5, 5), 0x000000);
    }
    marked(canvas, (r.x + 20, r.y + (r.h - 16).max(0) / 2), &child.text, (r.w - 20).max(0), ink(child));
}

fn group(canvas: &mut Canvas, r: Rect, child: &Child) {
    canvas.frame(Rect::new(r.x, r.y + 8, r.w, (r.h - 8).max(1)), 0x707070);
    let shown = split_mnemonic(&child.text).0;
    let width = (super::native::columns(shown.chars()) * 8).min(r.w - 16).max(0);
    canvas.fill(Rect::new(r.x + 8, r.y, width, 16), 0xC0C0C0);
    marked(canvas, (r.x + 8, r.y), &child.text, width, ink(child));
}

fn ink(child: &Child) -> u32 {
    if child.enabled { 0x000000 } else { 0x808080 }
}

/// A caption with its mnemonic underlined instead of the `&`.
pub(super) fn marked(canvas: &mut Canvas, (x, y): (i32, i32), text: &str, max: i32, color: u32) {
    let (shown, mark) = split_mnemonic(text);
    canvas.label(x, y, &shown, max, color);
    if let Some(at) = mark {
        underline(canvas, (x, y), &shown, at, max, color);
    }
}

/// The line below character `at` of a text drawn at (x, y).
pub(super) fn underline(canvas: &mut Canvas, (x, y): (i32, i32), shown: &str, at: usize, max: i32, color: u32) {
    let left = super::native::columns(shown.chars().take(at)) * 8;
    if left + 8 <= max {
        canvas.fill(Rect::new(x + left, y + 15, 8, 1), color);
    }
}

/// A push button; the default one has a second frame.
fn push(canvas: &mut Canvas, r: Rect, child: &Child, pressed: bool) {
    let (shown, mark) = split_mnemonic(&child.text);
    canvas.button(r, &shown, if pressed { 0xA0A0A0 } else { 0xE0E0E0 });
    if child.default {
        canvas.frame(Rect::new(r.x + 1, r.y + 1, (r.w - 2).max(0), (r.h - 2).max(0)), 0x404040);
    }
    let length = (super::native::columns(shown.chars())).min((r.w - 4) / 8);
    let at = (r.x + (r.w - length * 8) / 2, r.y + (r.h - 16) / 2);
    if let Some(mark) = mark {
        underline(canvas, at, &shown, mark, length * 8, 0x000000);
    }
    if !child.enabled {
        canvas.label(at.0, at.1, &shown, length * 8, 0x808080);
    }
}

fn list(canvas: &mut Canvas, r: Rect, child: &Child) {
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, 0x808080);
    let rows = ((r.h - 4) / LIST_ROW).max(0) as usize;
    for (n, text) in child.items.iter().enumerate().skip(child.top).take(rows) {
        let y = r.y + 2 + (n - child.top) as i32 * LIST_ROW;
        let selected = child.selected == Some(n);
        if selected {
            canvas.fill(Rect::new(r.x + 2, y, r.w - 4, LIST_ROW), 0x2060C0);
        }
        canvas.label(r.x + 4, y, text, r.w - 8, if selected { 0xFFFFFF } else { 0x000000 });
    }
}

pub(super) fn draw(canvas: &mut Canvas, content: Rect, id: u32) {
    // a window the user made smaller than its program laid it out does not show what hangs over
    canvas.clip(Some(content));
    let cues = super::native::peek(id, |w| w.cues) == Some(true);
    let mut open = None;
    for (child, pressed, focused) in super::native_children::children(id) {
        if child.common.hidden {
            continue;
        }
        let (x, y, w, h) = child.rect;
        let r = Rect::new(content.x + x, content.y + y, w, h);
        match child.kind {
            EDIT => edit(canvas, r, &child, focused),
            CHECKBOX | RADIO => tick(canvas, r, &child, pressed),
            GROUP => group(canvas, r, &child),
            LISTBOX => list(canvas, r, &child),
            BUTTON => push(canvas, r, &child, pressed),
            COMBO => common::combo(canvas, r, &child, focused),
            PROGRESS => common::progress(canvas, r, &child),
            STATUS => common::status(canvas, content, &child),
            SCROLL => scroll::draw(canvas, r, &child),
            TAB => tabs::draw(canvas, r, &child),
            LISTVIEW => listview::draw(canvas, r, &child),
            _ if child.prefix => marked(canvas, (r.x, r.y + (r.h - 16).max(0) / 2), &child.text, r.w, ink(&child)),
            _ => canvas.label(r.x, r.y + (r.h - 16).max(0) / 2, &child.text, r.w, ink(&child)),
        }
        if focused && cues && child.kind != EDIT {
            let h = if child.kind == COMBO { r.h.min(super::native_common::FIELD) } else { r.h };
            canvas.frame(Rect::new(r.x - 2, r.y - 1, r.w + 4, h + 2), 0x2060C0);
        }
        if focused && child.kind == COMBO && child.common.dropped {
            open = Some(child);
        }
    }
    scroll::draw_window(canvas, content, id);
    if let Some(child) = open {
        let height = super::native::peek(id, |w| w.height).unwrap_or(content.h);
        common::list(canvas, content, height, &child);
    }
    canvas.clip(None);
}
