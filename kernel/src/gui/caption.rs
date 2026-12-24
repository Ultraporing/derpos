//! The buttons of a title bar as Windows draws them: a line (minimise), a square (maximise), two squares (give the
//! old size back) and a cross (close).

use super::draw::{BLACK, Canvas, Rect};

/// Width and height of a title bar button.
pub const SIZE: i32 = 18;

#[derive(Clone, Copy)]
pub enum Glyph {
    Minimise,
    Maximise,
    Restore,
    Close,
}

fn square(canvas: &mut Canvas, x: i32, y: i32, side: i32) {
    canvas.frame(Rect::new(x, y, side, side), BLACK);
    canvas.fill(Rect::new(x, y, side, 2), BLACK);
}

/// A button at `r` (`SIZE` square) on a face of the given colour.
pub fn button(canvas: &mut Canvas, r: Rect, glyph: Glyph, face: u32) {
    canvas.button(r, "", face);
    match glyph {
        Glyph::Minimise => canvas.fill(Rect::new(r.x + 4, r.y + 12, 10, 2), BLACK),
        Glyph::Maximise => square(canvas, r.x + 4, r.y + 4, 10),
        Glyph::Restore => {
            square(canvas, r.x + 7, r.y + 3, 8);
            canvas.fill(Rect::new(r.x + 3, r.y + 7, 8, 8), face);
            square(canvas, r.x + 3, r.y + 7, 8);
        }
        Glyph::Close => {
            for i in 0..9 {
                canvas.fill(Rect::new(r.x + 4 + i, r.y + 4 + i, 2, 1), BLACK);
                canvas.fill(Rect::new(r.x + 12 - i, r.y + 4 + i, 2, 1), BLACK);
            }
        }
    }
}
