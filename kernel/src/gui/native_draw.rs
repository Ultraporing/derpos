//! Painting into a program window's surface (the GDI functions): rectangles, pixels, lines, ellipses and text in the
//! 8x16 font. Every coordinate is clipped to the surface before it is used.

use super::native::{Native, near};
use crate::text;

impl Native {
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32) {
        let (x0, x1) = (x0.max(0), x1.min(self.width));
        if x0 >= x1 {
            return;
        }
        for y in y0.max(0)..y1.min(self.height) {
            let row = (y * self.width) as usize;
            self.pixels[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize] = color;
        }
    }

    pub fn line(&mut self, from: (i32, i32), to: (i32, i32), color: u32) {
        let (mut x, mut y) = (near(from.0), near(from.1));
        let to = (near(to.0), near(to.1));
        let (dx, dy) = ((to.0 - x).abs(), -(to.1 - y).abs());
        let (sx, sy) = (if x < to.0 { 1 } else { -1 }, if y < to.1 { 1 } else { -1 });
        let mut error = dx + dy;
        // as on Windows, the end point is not drawn
        for _ in 0..8192 {
            if (x, y) == to {
                break;
            }
            self.pixel(x, y, color);
            let doubled = 2 * error;
            if doubled >= dy {
                error += dy;
                x += sx;
            }
            if doubled <= dx {
                error += dx;
                y += sy;
            }
        }
    }

    /// Text in the 8x16 font; the background is painted unless the context is transparent.
    pub fn text(&mut self, x: i32, y: i32, chars: impl IntoIterator<Item = char>) {
        let context = self.context;
        let (x, y) = (near(x), near(y));
        let mut column = 0;
        for c in chars {
            let g = text::glyph(c);
            if g.cells == 0 {
                continue;
            }
            let left = x + column * 8;
            let width = g.cells as i32 * 8;
            if !context.transparent {
                self.fill(left, y, left + width, y + 16, context.background);
            }
            for row in 0..16 {
                for dx in 0..width as usize {
                    if g.pixel(dx, row) {
                        self.pixel(left + dx as i32, y + row as i32, context.text);
                    }
                }
            }
            column += g.cells as i32;
        }
    }

    /// An ellipse in the rectangle (right and bottom excluded): filled with the brush, outlined with the pen.
    pub fn ellipse(&mut self, left: i32, top: i32, right: i32, bottom: i32) {
        let (left, top, right, bottom) = (near(left), near(top), near(right), near(bottom));
        let (width, height) = ((right - left) as i128, (bottom - top) as i128);
        if width <= 0 || height <= 0 {
            return;
        }
        let context = self.context;
        // a pixel is inside when its center lies in the ellipse: (2x+1-l-r)^2 h^2 + (2y+1-t-b)^2 w^2 <= w^2 h^2
        let inside = |x: i32, y: i32| {
            let (u, v) = (
                (2 * x as i128 + 1 - left as i128 - right as i128),
                (2 * y as i128 + 1 - top as i128 - bottom as i128),
            );
            u * u * height * height + v * v * width * width <= width * width * height * height
        };
        for y in top.max(0)..bottom.min(self.height) {
            for x in left.max(0)..right.min(self.width) {
                if !inside(x, y) {
                    continue;
                }
                let edge = !inside(x - 1, y) || !inside(x + 1, y) || !inside(x, y - 1) || !inside(x, y + 1);
                let color = if edge { context.pen.or(context.brush) } else { context.brush };
                if let Some(color) = color {
                    self.pixels[(y * self.width + x) as usize] = color;
                }
            }
        }
    }
}

/// The columns a text takes in the 8x16 font.
pub fn columns(chars: impl IntoIterator<Item = char>) -> i32 {
    chars.into_iter().map(|c| text::glyph(c).cells as i32).sum()
}
