//! Colored text for the highlighter (docs/highlight.md). A color is console state, never part of the text: what
//! goes into a pipe or a file (`redirect`) and to the serial port stays plain. While the desktop collects the
//! output, a color change travels to the terminal window as one private use character (`COLOR_BASE` + palette
//! index); the same characters coming from a program or a file are replaced by U+FFFD (`collect`), so text can
//! neither forge a color nor a terminal tag.

use super::{Console, LIGHT_GREY, TAG_BASE, mine};
use crate::text;

/// A color change in the collected output: this plus an index into `highlight::theme::PALETTE`.
pub const COLOR_BASE: u32 = 0xE200;
/// Back to the terminal's own text color.
pub const COLOR_RESET: u32 = 0xE2FF;

/// Characters the console itself puts into collected output (terminal tags and colors): never from text.
pub(super) fn reserved(c: char) -> bool {
    (TAG_BASE..=COLOR_RESET).contains(&(c as u32))
}

/// Does the output of the caller go to the screen (or a desktop terminal), not into a pipe or a file?
pub fn to_screen() -> bool {
    mine(|c| c.redirect.is_none())
}

impl Console {
    /// The text color from now on; a desktop terminal hears of it through a mark in the collected output.
    fn pen(&mut self, fg: u32) {
        if self.fg == fg {
            return;
        }
        self.fg = fg;
        let Some(capture) = &mut self.capture else { return };
        let index = crate::highlight::palette_index(fg).filter(|_| fg != LIGHT_GREY);
        let code = index.map_or(COLOR_RESET, |i| COLOR_BASE + i as u32);
        if self.tag != self.last_tag {
            self.last_tag = self.tag;
            capture.push(char::from_u32(TAG_BASE + self.tag as u32).unwrap_or('?'));
        }
        capture.push(char::from_u32(code).unwrap_or('?'));
    }
}

/// Prints characters each in its color (0xRRGGBB); the color before is back afterwards.
pub fn print_colored(items: impl IntoIterator<Item = (char, u32)>) {
    mine(|c| {
        let before = c.fg;
        for (ch, fg) in items {
            c.pen(fg);
            c.put(ch);
        }
        c.pen(before);
    });
}

/// Draws the last characters before the cursor again, each in its color, without printing anything (nothing
/// goes to the serial port or a pipe). For the command line, whose words change color while they are typed.
/// The items are what was printed last, in order; combining marks are left out by the caller.
pub fn repaint_tail(items: &[(char, u32)]) {
    mine(|c| {
        if c.fb.is_null() || c.shadow.is_empty() || c.capture.is_some() || c.redirect.is_some() {
            return;
        }
        let (cx, cy, fg) = (c.cx, c.cy, c.fg);
        let columns = c.width / 8;
        let (mut x, mut y) = (cx, cy);
        let mut places = alloc::vec::Vec::with_capacity(items.len());
        for &(ch, color) in items.iter().rev() {
            let cells = text::cells(ch);
            if cells == 0 {
                continue;
            }
            if x >= cells {
                x -= cells;
            } else if y > 0 {
                y -= 1;
                x = c.end_of_row(y).min(columns).saturating_sub(cells);
            } else {
                break;
            }
            places.push((x, y, ch, color));
        }
        for (x, y, ch, color) in places {
            (c.cx, c.cy, c.fg) = (x, y, color);
            c.draw(&text::glyph(ch), false);
        }
        (c.cx, c.cy, c.fg) = (cx, cy, fg);
        c.blank(true); // the cursor
    });
}
