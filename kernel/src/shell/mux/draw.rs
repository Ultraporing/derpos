//! What the mux draws itself on the screen of its console: the borders between the panes (those around the
//! focused pane in green) and the status line at the bottom (console, windows, focused pane, clock).

use super::layout::{Rect, border_char};
use crate::console::{self, BLACK, LIGHT_GREEN, LIGHT_GREY};
use alloc::format;
use alloc::string::String;

/// Draws the borders: every cell of `area` that no pane covers.
pub fn borders(host: u8, panes: &[(u8, Rect)], area: Rect, focus: u8) {
    if panes.len() < 2 {
        return;
    }
    let (_, _, width, height) = area;
    let inside = |c: usize, r: usize| panes.iter().any(|&(_, (x, y, w, h))| c >= x && c < x + w && r >= y && r < y + h);
    let border = |c: isize, r: isize| {
        c >= 0 && r >= 0 && (c as usize) < width && (r as usize) < height && !inside(c as usize, r as usize)
    };
    let (fx, fy, fw, fh) = panes.iter().find(|(id, _)| *id == focus).map(|p| p.1).unwrap_or_default();
    let near = |c: usize, r: usize| c + 1 >= fx && c <= fx + fw && r + 1 >= fy && r <= fy + fh;
    let mut cell = [0u8; 4];
    for r in 0..height {
        for c in 0..width {
            let (ci, ri) = (c as isize, r as isize);
            if !border(ci, ri) {
                continue;
            }
            let ch = border_char(border(ci, ri - 1), border(ci, ri + 1), border(ci - 1, ri), border(ci + 1, ri));
            let color = if near(c, r) { LIGHT_GREEN } else { LIGHT_GREY };
            console::paint(host, c, r, ch.encode_utf8(&mut cell), color, BLACK);
        }
    }
}

/// The clock of the status line: hours and minutes of the local time, dashes if the clock does not work.
pub fn clock() -> String {
    match crate::clock::local::local_time() {
        Some((civil, _)) => format!("{:02}:{:02}", civil.hour, civil.minute),
        None => String::from("--:--"),
    }
}

/// Draws the status line on the last row: `left` at the start, `right` at the end, cut to `cols` columns.
pub fn status(host: u8, row: usize, cols: usize, left: &str, right: &str) {
    let used = left.chars().count() + right.chars().count();
    let mut line = String::from(left);
    (used..cols).for_each(|_| line.push(' '));
    line.push_str(right);
    let line: String = line.chars().take(cols).collect();
    console::paint(host, 0, row, &line, BLACK, LIGHT_GREEN);
}
