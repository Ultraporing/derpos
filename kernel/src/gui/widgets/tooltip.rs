//! A tooltip: a small yellow box with one line of text next to the pointer, kept inside the bounds.

use super::{BLACK, Canvas, Rect};
use crate::text;

/// Draws `text` near `at` (below and to the right of it, or above and to the left when that would leave `bounds`).
pub fn tooltip(c: &mut Canvas, text: &str, at: (i32, i32), bounds: Rect) {
    let w = text::columns(text) as i32 * 8 + 10;
    let h = 22;
    let x = if at.0 + 12 + w > bounds.x + bounds.w { at.0 - 4 - w } else { at.0 + 12 };
    let y = if at.1 + 20 + h > bounds.y + bounds.h { at.1 - 4 - h } else { at.1 + 20 };
    let r = Rect::new(x.max(bounds.x), y.max(bounds.y), w, h);
    c.fill(r, 0xFFFFE1);
    c.frame(r, BLACK);
    c.label(r.x + 5, r.y + 3, text, (w - 10) / 8, BLACK);
}
