//! How the desktop draws the controls of a program's window.

use super::draw::{Canvas, Rect};
use super::native_children::{BUTTON, CHECKBOX, Child, EDIT, GROUP, LIST_ROW, LISTBOX, RADIO};
use alloc::string::String;

fn edit(canvas: &mut Canvas, r: Rect, child: &Child, focused: bool) {
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, if focused { 0x2060C0 } else { 0x808080 });
    let shown = (r.w - 8) / 8;
    let skip = (child.text.chars().count() as i32 + focused as i32 - shown).max(0) as usize;
    let visible: String = child.text.chars().skip(skip).collect();
    canvas.label(r.x + 4, r.y + (r.h - 16).max(0) / 2, &visible, r.w - 8, 0x000000);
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
    canvas.label(r.x + 20, r.y + (r.h - 16).max(0) / 2, &child.text, (r.w - 20).max(0), 0x000000);
}

fn group(canvas: &mut Canvas, r: Rect, child: &Child) {
    canvas.frame(Rect::new(r.x, r.y + 8, r.w, (r.h - 8).max(1)), 0x707070);
    let width = (super::native::columns(child.text.chars()) * 8).min(r.w - 16).max(0);
    canvas.fill(Rect::new(r.x + 8, r.y, width, 16), 0xC0C0C0);
    canvas.label(r.x + 8, r.y, &child.text, width, 0x000000);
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
    for (child, pressed) in super::native_children::children(id) {
        let (x, y, w, h) = child.rect;
        let r = Rect::new(content.x + x, content.y + y, w, h);
        match child.kind {
            EDIT => edit(canvas, r, &child, pressed),
            CHECKBOX | RADIO => tick(canvas, r, &child, pressed),
            GROUP => group(canvas, r, &child),
            LISTBOX => list(canvas, r, &child),
            BUTTON => canvas.button(r, &child.text, if pressed { 0xA0A0A0 } else { 0xE0E0E0 }),
            _ => canvas.label(r.x, r.y + (r.h - 16).max(0) / 2, &child.text, r.w, 0x000000),
        }
    }
    canvas.clip(None);
}
