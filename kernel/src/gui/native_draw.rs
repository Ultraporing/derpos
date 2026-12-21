//! More drawing on a program's surface: ellipses. Every coordinate is clipped to the surface before it is used.

use super::native::{Native, near};

impl Native {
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
