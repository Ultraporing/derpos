//! The rat theme's pictures (`art.rs`): a wallpaper with the sitting rat and its cheese, and the rat's head for the
//! start button. The wallpaper is drawn once per screen size and kept.

use super::draw::{Canvas, Rect};
use crate::art;
use alloc::vec::Vec;

const SKY_TOP: u32 = 0x463C36;
const SKY_BOTTOM: u32 = 0x2A2420;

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
            paint(&mut self.pixels, w.max(0) as usize, h.max(0) as usize);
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

/// The colour of the background in a row.
fn sky(y: usize, h: usize) -> u32 {
    art::blend(SKY_TOP, SKY_BOTTOM, (y * 255 / h.max(1)) as u32)
}

fn paint(pixels: &mut [u32], w: usize, h: usize) {
    if w == 0 || h == 0 {
        return;
    }
    for (y, row) in pixels.chunks_exact_mut(w).enumerate() {
        row.fill(sky(y, h));
    }
    let (width, height) = art::MASCOT.size();
    let tall = h * 9 / 20;
    let wide = tall * width / height.max(1);
    let margin = h / 10;
    let floor = h.saturating_sub(super::TASKBAR as usize + h / 20);
    if wide + margin > w || tall > floor {
        return;
    }
    let (left, top) = (w - wide - margin, floor - tall);
    art::MASCOT.draw(wide, tall, |x, y, colour, opacity| {
        let at = (top + y) * w + left + x;
        pixels[at] = art::blend(pixels[at], colour, opacity);
    });
}

/// How many pixels of a wallpaper of this size are not background (selftest).
pub fn drawn(pixels: &[u32], w: usize, h: usize) -> usize {
    pixels.chunks_exact(w.max(1)).enumerate().map(|(y, row)| row.iter().filter(|&&p| p != sky(y, h)).count()).sum()
}

/// The rat head on the start button and in the start menu, in an 18x18 square at (x, y).
pub fn logo(canvas: &mut Canvas, x: i32, y: i32) {
    let (width, height) = art::HEAD.size();
    let tall = 18 * height / width.max(1);
    let top = y + (18 - tall as i32) / 2;
    let mut under = [0u32; 18 * 18];
    for (n, p) in under.iter_mut().enumerate() {
        *p = canvas.get(x + (n % 18) as i32, y + (n / 18) as i32);
    }
    art::HEAD.draw(18, tall, |dx, dy, colour, opacity| {
        let below = under[((top - y) as usize + dy) * 18 + dx];
        canvas.fill(Rect::new(x + dx as i32, top + dy as i32, 1, 1), art::blend(below, colour, opacity));
    });
}
