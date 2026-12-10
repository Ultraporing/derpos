//! The art of the rat theme, drawn in code (our own, integer arithmetic only): a wallpaper with a sitting rat and
//! a wedge of cheese, and a rat head for the start button. The wallpaper is drawn once per screen size and kept.

use super::draw::{Canvas, Rect};
use alloc::vec::Vec;

pub const FUR: u32 = 0x6E625A;
pub const PINK: u32 = 0xE296A2;
const FUR_LIGHT: u32 = 0x8A7D74;
const FUR_DARK: u32 = 0x55493F;
const EYE: u32 = 0x141010;
const WHISKER: u32 = 0xC8BEB4;
const CHEESE: u32 = 0xE8C048;
const CHEESE_EDGE: u32 = 0xC09A28;
const HOLE: u32 = 0xC8A030;
const SKY_TOP: u32 = 0x463C36;
const SKY_BOTTOM: u32 = 0x2A2420;

/// A picture in memory and how to draw into it.
struct Pic<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
}

impl Pic<'_> {
    fn dot(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y * self.w + x) as usize] = color;
        }
    }

    /// A filled ellipse around (cx, cy) with radii rx, ry.
    fn ellipse(&mut self, cx: i32, cy: i32, rx: i32, ry: i32, color: u32) {
        let (rx, ry) = (i64::from(rx.max(1)), i64::from(ry.max(1)));
        for dy in -ry..=ry {
            for dx in -rx..=rx {
                if dx * dx * ry * ry + dy * dy * rx * rx <= rx * rx * ry * ry {
                    self.dot(cx + dx as i32, cy + dy as i32, color);
                }
            }
        }
    }

    /// A line one pixel wide.
    fn line(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), color: u32) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for k in 0..=steps {
            self.dot(x0 + (x1 - x0) * k / steps, y0 + (y1 - y0) * k / steps, color);
        }
    }

    /// A curve from `a` over `c` to `b` (quadratic Bézier) that gets thinner from `thick` to `thin`.
    fn tail(&mut self, a: (i32, i32), c: (i32, i32), b: (i32, i32), thick: i32, thin: i32, color: u32) {
        const STEPS: i32 = 256;
        for k in 0..=STEPS {
            let (s, t) = (STEPS - k, k);
            let x = (s * s * a.0 + 2 * s * t * c.0 + t * t * b.0) / (STEPS * STEPS);
            let y = (s * s * a.1 + 2 * s * t * c.1 + t * t * b.1) / (STEPS * STEPS);
            let r = thick + (thin - thick) * k / STEPS;
            self.ellipse(x, y, r, r, color);
        }
    }
}

/// The rat theme's wallpaper, kept for the screen size it was drawn for.
pub struct Wallpaper {
    size: (i32, i32),
    pixels: Vec<u32>,
}

impl Wallpaper {
    pub fn new() -> Wallpaper {
        Wallpaper { size: (0, 0), pixels: Vec::new() }
    }

    /// The picture for a screen of this size (drawn now if the size is new).
    pub fn pixels(&mut self, w: i32, h: i32) -> &[u32] {
        if self.size != (w, h) {
            self.size = (w, h);
            self.pixels = alloc::vec![0; (w.max(0) * h.max(0)) as usize];
            let mut pic = Pic { px: &mut self.pixels, w, h };
            paint(&mut pic);
        }
        &self.pixels
    }
}

/// One channel of a colour between two (`k` of `n`).
fn mix(a: u32, b: u32, k: i32, n: i32) -> u32 {
    let channel = |shift: u32| {
        let (x, y) = (((a >> shift) & 0xFF) as i32, ((b >> shift) & 0xFF) as i32);
        ((x + (y - x) * k / n.max(1)) as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn paint(pic: &mut Pic) {
    let (w, h) = (pic.w, pic.h);
    for y in 0..h {
        let color = mix(SKY_TOP, SKY_BOTTOM, y, h);
        pic.px[(y * w) as usize..((y + 1) * w) as usize].fill(color);
    }
    // the unit: a fortieth of the height; tenths of it below (`at`)
    let u = (h / 40).max(4);
    let floor = h - super::TASKBAR - 2 * u;
    let at = |base: i32, tenths: i32| base + tenths * u / 10;
    let (bx, by) = (w - 18 * u, floor - 5 * u);
    // the tail first: it lies behind the body
    pic.tail((at(bx, 60), at(by, 25)), (at(bx, 160), at(by, 60)), (at(bx, 120), at(by, -40)), u * 7 / 10, u / 4, PINK);
    // body, belly, hind leg
    pic.ellipse(bx, by, 7 * u, 5 * u, FUR);
    pic.ellipse(at(bx, -10), at(by, 18), 5 * u, 3 * u, FUR_LIGHT);
    pic.ellipse(at(bx, 35), at(by, 25), 3 * u, at(0, 25), FUR_DARK);
    // head and snout
    pic.ellipse(at(bx, -65), at(by, -20), 4 * u, 3 * u, FUR);
    pic.ellipse(at(bx, -100), at(by, -12), at(0, 22), at(0, 17), FUR);
    // the ear: fur with a pink inside
    pic.ellipse(at(bx, -55), at(by, -52), 2 * u, 2 * u, FUR);
    pic.ellipse(at(bx, -55), at(by, -52), at(0, 13), at(0, 13), PINK);
    // eye with a light spot, nose
    pic.ellipse(at(bx, -85), at(by, -30), at(0, 6), at(0, 6), EYE);
    pic.dot(at(bx, -87), at(by, -32), 0xFFFFFF);
    pic.ellipse(at(bx, -122), at(by, -14), at(0, 6), at(0, 5), PINK);
    // whiskers
    let root = (at(bx, -112), at(by, -10));
    for (dx, dy) in [(-45, -16), (-48, 2), (-42, 18)] {
        pic.line(root, (at(root.0, dx), at(root.1, dy)), WHISKER);
    }
    // feet
    for fx in [-40, 30] {
        pic.ellipse(at(bx, fx), at(by, 48), at(0, 14), at(0, 6), PINK);
    }
    // a wedge of cheese in front of the nose, with holes
    let (cx, cy) = (at(bx, -230), at(by, 50));
    let (cw, ch) = (8 * u, 4 * u);
    for row in 0..ch {
        let length = cw * (row + 1) / ch;
        for x in 0..length {
            let edge = row == ch - 1 || x == 0 || x == length - 1;
            pic.dot(cx + x, cy - ch + row, if edge { CHEESE_EDGE } else { CHEESE });
        }
    }
    for (hx, hy, r) in [(18, -12, 5), (48, -10, 4), (25, -25, 3), (55, -6, 3)] {
        pic.ellipse(at(cx, hx), at(cy, hy), at(0, r), at(0, r), HOLE);
    }
}

/// The rat head on the start button and in the start menu, in an 18x18 square at (x, y).
pub fn logo(canvas: &mut Canvas, x: i32, y: i32) {
    let mut px = [0u32; 18 * 18];
    let mut pic = Pic { px: &mut px, w: 18, h: 18 };
    pic.ellipse(4, 4, 3, 3, FUR);
    pic.ellipse(13, 4, 3, 3, FUR);
    pic.ellipse(4, 4, 1, 1, PINK);
    pic.ellipse(13, 4, 1, 1, PINK);
    pic.ellipse(9, 10, 6, 5, FUR);
    pic.ellipse(9, 14, 3, 2, FUR_LIGHT);
    pic.dot(6, 9, EYE);
    pic.dot(7, 9, EYE);
    pic.dot(11, 9, EYE);
    pic.dot(12, 9, EYE);
    pic.ellipse(9, 14, 1, 1, PINK);
    for (n, &color) in px.iter().enumerate() {
        if color != 0 {
            canvas.fill(Rect::new(x + (n % 18) as i32, y + (n / 18) as i32, 1, 1), color);
        }
    }
}
