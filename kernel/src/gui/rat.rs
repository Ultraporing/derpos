//! The rat theme's pictures (`art.rs`): the wallpaper (the rat with its cheese in a kitchen at night) and its head for the
//! start button. The wallpaper is drawn once per screen size and kept.

use super::draw::{Canvas, Rect};
use crate::art;
use alloc::vec::Vec;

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
            art::wallpaper(&mut self.pixels, w.max(0) as usize, h.max(0) as usize);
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
