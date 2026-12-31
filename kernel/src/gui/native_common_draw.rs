//! How the desktop draws combo boxes, progress bars and status bars.

use super::draw::{Canvas, Rect};
use super::native_children::{Child, LIST_ROW};
use super::native_common::{FIELD, STATUS_HEIGHT, drop_list};
use alloc::string::String;

/// The closed field: the chosen text and the arrow.
pub fn combo(canvas: &mut Canvas, r: Rect, child: &Child, focused: bool) {
    let field = Rect::new(r.x, r.y, r.w, r.h.min(FIELD));
    canvas.fill(field, if child.enabled { 0xFFFFFF } else { 0xE0E0E0 });
    canvas.frame(field, if focused { 0x2060C0 } else { 0x808080 });
    let side = (field.h - 4).max(0);
    let button = Rect::new(field.x + field.w - side - 2, field.y + 2, side, side);
    canvas.fill(button, 0xD0D0D0);
    for row in 0..4 {
        canvas.fill(Rect::new(button.x + side / 2 - 4 + row, button.y + side / 2 - 2 + row, 9 - 2 * row, 1), 0);
    }
    let ink = if child.enabled { 0x000000 } else { 0x808080 };
    let y = field.y + (field.h - 16).max(0) / 2;
    let room = field.w - side - 10;
    if child.common.editable {
        // the end of the text stays visible, with the caret behind it
        let shown = (room / 8 - 1).max(0) as usize;
        let skip = child.text.chars().count().saturating_sub(shown);
        let visible: String = child.text.chars().skip(skip).collect();
        canvas.label(field.x + 4, y, &visible, room, ink);
        if focused {
            let caret = field.x + 4 + super::native::columns(visible.chars()) * 8;
            canvas.fill(Rect::new(caret.min(button.x - 2), field.y + 3, 1, (field.h - 6).max(1)), 0x000000);
        }
    } else if let Some(text) = child.selected.and_then(|at| child.items.get(at)) {
        canvas.label(field.x + 4, y, text, room, ink);
    }
}

/// The open list, over the other controls.
pub fn list(canvas: &mut Canvas, content: Rect, client_height: i32, child: &Child) {
    let ((x, y, width, height), rows) = drop_list(client_height, child);
    let r = Rect::new(content.x + x, content.y + y, width, height);
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, 0x000000);
    for (n, text) in child.items.iter().enumerate().skip(child.top).take(rows) {
        let y = r.y + 2 + (n - child.top) as i32 * LIST_ROW;
        let selected = child.selected == Some(n);
        if selected {
            canvas.fill(Rect::new(r.x + 2, y, r.w - 4, LIST_ROW), 0x2060C0);
        }
        canvas.label(r.x + 4, y, text, r.w - 8, if selected { 0xFFFFFF } else { 0x000000 });
    }
}

pub fn progress(canvas: &mut Canvas, r: Rect, child: &Child) {
    let common = &child.common;
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, 0x808080);
    let span = i64::from(common.high) - i64::from(common.low);
    let done = i64::from(common.position) - i64::from(common.low);
    if span > 0 {
        let width = (i64::from((r.w - 4).max(0)) * done.clamp(0, span) / span) as i32;
        canvas.fill(Rect::new(r.x + 2, r.y + 2, width, (r.h - 4).max(0)), 0x2060C0);
    }
}

/// Along the bottom of the window, wherever the program put it.
pub fn status(canvas: &mut Canvas, content: Rect, child: &Child) {
    let r = Rect::new(content.x, content.y + content.h - STATUS_HEIGHT, content.w, STATUS_HEIGHT);
    canvas.fill(r, 0xD0D0D0);
    canvas.fill(Rect::new(r.x, r.y, r.w, 1), 0x808080);
    let mut left = 0;
    for (n, &edge) in child.common.parts.iter().enumerate() {
        let right = if edge < 0 { r.w } else { edge.clamp(left, r.w) };
        if n > 0 {
            canvas.fill(Rect::new(r.x + left, r.y + 3, 1, r.h - 5), 0x808080);
        }
        if let Some(text) = child.items.get(n) {
            canvas.label(r.x + left + 4, r.y + 3, text, (right - left - 6).max(0), 0x000000);
        }
        left = right;
    }
}
