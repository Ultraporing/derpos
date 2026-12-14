//! The pictures of DerpOS. `head.bin` (the rat's head) holds width and height (16 bit each), then runs of
//! `count a r g b`. `wall.bin` (the rat theme's wallpaper) holds width and height, then the zlib stream of its rows,
//! each byte minus the same channel of the pixel before. Claude made both for this project with FLUX.2 klein 4B
//! (Apache 2.0).

use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub struct Art(&'static [u8]);

/// The rat's head, for the boot screen and the start button.
pub const HEAD: Art = Art(include_bytes!("gui/head.bin"));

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

static WALL: &[u8] = include_bytes!("gui/wall.bin");
/// Where the rat sits in the wallpaper, as thousandths of its width: it stays visible when the sides are cut off.
const RAT_AT: usize = 820;

/// The wallpaper as (width, height, pixels `0x00RRGGBB`); `None` if it does not unpack.
fn wall() -> Option<(usize, usize, Vec<u32>)> {
    let word = |at: usize| WALL.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let (width, height) = (word(0)?, word(2)?);
    let raw = crate::crypto::inflate::zlib_decompress(WALL.get(4..)?, width * height * 3).ok()?;
    if width < 2 || height < 2 || raw.len() != width * height * 3 {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height);
    for row in raw.chunks_exact(width * 3) {
        let mut before = [0u8; 3];
        for part in row.chunks_exact(3) {
            for (sum, &step) in before.iter_mut().zip(part) {
                *sum = sum.wrapping_add(step);
            }
            pixels.push(u32::from_be_bytes([0, before[0], before[1], before[2]]));
        }
    }
    Some((width, height, pixels))
}

/// Fills a `w` x `h` screen with the wallpaper, scaled (bilinear) until it covers all of it.
pub fn wallpaper(out: &mut [u32], w: usize, h: usize) -> bool {
    let Some((width, height, pixels)) = wall() else { return false };
    if w == 0 || h == 0 || out.len() < w * h {
        return false;
    }
    // source pixels per screen pixel, in 65536ths
    let step = ((width << 16) / w).min((height << 16) / h);
    let (spare_x, spare_y) = ((width << 16) - w * step, (height << 16) - h * step);
    let left = (width * RAT_AT / 1000 << 16).saturating_sub(w * step * 3 / 4).min(spare_x);
    let top = spare_y / 2;
    for (y, row) in out.chunks_exact_mut(w).take(h).enumerate() {
        let at_y = top + y * step;
        let (y0, down) = (at_y >> 16, (at_y >> 8 & 0xFF) as u32);
        let y1 = (y0 + 1).min(height - 1);
        for (x, pixel) in row.iter_mut().enumerate() {
            let at_x = left + x * step;
            let (x0, along) = (at_x >> 16, (at_x >> 8 & 0xFF) as u32);
            let x1 = (x0 + 1).min(width - 1);
            let upper = blend(pixels[y0 * width + x0], pixels[y0 * width + x1], along);
            let lower = blend(pixels[y1 * width + x0], pixels[y1 * width + x1], along);
            *pixel = blend(upper, lower, down);
        }
    }
    true
}
