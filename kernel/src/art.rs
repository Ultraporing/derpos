//! The mascot pictures of DerpOS. `head.bin` and `mascot.bin` hold width and height (16 bit each), then runs of
//! `count a r g b`. Both were generated with FLUX.2 klein 4B (Apache 2.0) by Claude for this project and are cut out
//! of their plain background.

use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub struct Art(&'static [u8]);

/// The rat's head, for the boot screen and the start button.
pub const HEAD: Art = Art(include_bytes!("gui/head.bin"));
/// The sitting rat with its cheese, for the wallpaper.
pub const MASCOT: Art = Art(include_bytes!("gui/mascot.bin"));

impl Art {
    pub fn size(self) -> (usize, usize) {
        let word = |at: usize| self.0.get(at).copied().unwrap_or(0) as usize;
        (word(0) | word(1) << 8, word(2) | word(3) << 8)
    }

    /// The picture as `0xAARRGGBB`.
    fn pixels(self) -> Vec<u32> {
        let (width, height) = self.size();
        let mut pixels = Vec::with_capacity(width * height);
        for run in self.0.get(4..).unwrap_or(&[]).chunks_exact(5) {
            let value = u32::from_be_bytes([run[1], run[2], run[3], run[4]]);
            let end = (pixels.len() + run[0] as usize).min(width * height);
            pixels.resize(end, value);
        }
        pixels.resize(width * height, 0);
        pixels
    }

    /// Draws the picture scaled to `to_width` x `to_height`; `put(x, y, colour, opacity)` with opacity up to 255.
    /// Each pixel is the average of the source pixels it covers.
    pub fn draw(self, to_width: usize, to_height: usize, mut put: impl FnMut(usize, usize, u32, u32)) {
        let (width, height) = self.size();
        if width == 0 || height == 0 {
            return;
        }
        let pixels = self.pixels();
        for y in 0..to_height {
            let top = y * height / to_height;
            let bottom = ((y + 1) * height / to_height).max(top + 1);
            for x in 0..to_width {
                let left = x * width / to_width;
                let right = ((x + 1) * width / to_width).max(left + 1);
                let (mut alpha, mut sum, mut total) = (0u32, [0u32; 3], 0u32);
                for row in top..bottom {
                    for &p in &pixels[row * width + left..row * width + right] {
                        let a = p >> 24;
                        alpha += a;
                        total += 1;
                        for (part, shift) in sum.iter_mut().zip([16, 8, 0]) {
                            *part += (p >> shift & 0xFF) * a;
                        }
                    }
                }
                if alpha > 0 {
                    let [r, g, b] = sum.map(|part| part / alpha);
                    put(x, y, r << 16 | g << 8 | b, alpha / total);
                }
            }
        }
    }
}

/// `colour` with `opacity` (up to 255) over `under`.
pub fn blend(under: u32, colour: u32, opacity: u32) -> u32 {
    [16, 8, 0].iter().fold(0, |out, &shift| {
        let (low, high) = (under >> shift & 0xFF, colour >> shift & 0xFF);
        out | ((low * (255 - opacity.min(255)) + high * opacity.min(255)) / 255) << shift
    })
}
