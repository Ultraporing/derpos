//! Double-buffered drawing: everything is composed in RAM, then only the pixels
//! that changed are written to video memory. Colors are 0xRRGGBB, text Unicode.

use super::present::Presenter;
use crate::{process, text};
use alloc::vec::Vec;

pub const BLACK: u32 = 0;
pub const WHITE: u32 = 0xFFFFFF;

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    /// The rectangle moved, and shrunk if it must be, to lie within `area`.
    pub fn inside(&self, area: Rect) -> Rect {
        let (w, h) = (self.w.min(area.w), self.h.min(area.h));
        Rect::new(self.x.clamp(area.x, area.x + area.w - w), self.y.clamp(area.y, area.y + area.h - h), w, h)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    back: Vec<u32>,
    /// What rectangles and text may paint (`clip`).
    clip: Rect,
    screen: Presenter,
}

impl Canvas {
    /// `fb` must point to `stride * height` pixels of video memory. The canvas is upright: its size is the screen's,
    /// swapped when the picture is turned by a quarter and smaller when zoomed.
    pub unsafe fn new(fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) -> Canvas {
        let mode = crate::screen::mode();
        let (w, h) = mode.picture(width, height);
        Canvas {
            width: w as i32,
            height: h as i32,
            back: alloc::vec![0; w * h],
            clip: Rect::new(0, 0, w as i32, h as i32),
            // SAFETY: the caller's promise about `fb`
            screen: unsafe { Presenter::new(fb, width, height, stride, bgr, mode) },
        }
    }

    /// The pixel at (x, y) of the picture being drawn (0 outside it).
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        self.back.get((y * self.width + x) as usize).copied().unwrap_or(0)
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let c = self.clip;
        let (x0, x1) = (r.x.max(c.x), (r.x + r.w).min(c.x + c.w));
        if x0 >= x1 {
            return;
        }
        for y in r.y.max(c.y)..(r.y + r.h).min(c.y + c.h) {
            let row = (y * self.width) as usize;
            self.back[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }

    /// A picture with premultiplied alpha over what is there, cut to the clip.
    pub fn blend(&mut self, x: i32, y: i32, picture: &process::Image) {
        let c = self.clip;
        for row in y.max(c.y)..y.saturating_add(picture.height).min(c.y + c.h) {
            for column in x.max(c.x)..x.saturating_add(picture.width).min(c.x + c.w) {
                let source = picture.pixels[((row - y) * picture.width + column - x) as usize];
                let at = (row * self.width + column) as usize;
                self.back[at] = process::over_pixel(source, self.back[at]) & 0x00FF_FFFF;
            }
        }
    }

    pub fn frame(&mut self, r: Rect, color: u32) {
        self.fill(Rect::new(r.x, r.y, r.w, 1), color);
        self.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), color);
        self.fill(Rect::new(r.x, r.y, 1, r.h), color);
        self.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), color);
    }

    /// Until the next call rectangles and text paint only inside `area` (`None`: anywhere on the screen).
    pub fn clip(&mut self, area: Option<Rect>) {
        let (width, height) = (self.width, self.height);
        let r = area.unwrap_or(Rect::new(0, 0, width, height));
        let (x, y) = (r.x.max(0), r.y.max(0));
        self.clip = Rect::new(x, y, ((r.x + r.w).min(width) - x).max(0), ((r.y + r.h).min(height) - y).max(0));
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if self.clip.contains(x, y) {
            self.back[(y * self.width + x) as usize] = color;
        }
    }

    /// Text with transparent background, cut off after `max` columns.
    pub fn text(&mut self, x: i32, y: i32, text: impl IntoIterator<Item = char>, max: i32, color: u32) {
        self.text_colored(x, y, text.into_iter().map(|c| (c, color)), max);
    }

    /// Text with a color per character (highlighted text), transparent background, cut off after `max` columns.
    pub fn text_colored(&mut self, x: i32, y: i32, text: impl IntoIterator<Item = (char, u32)>, max: i32) {
        let mut column = 0;
        for (c, color) in text {
            let g = text::glyph(c);
            if column + g.cells as i32 > max {
                break;
            }
            // a combining mark goes over what is left of the pen
            if g.cells == 0 && column == 0 {
                continue;
            }
            let left = x + column * 8 - if g.cells == 0 { g.shift as i32 } else { 0 };
            let width = if g.cells == 0 { g.width() } else { g.cells * 8 };
            for row in 0..16 {
                for dx in 0..width {
                    if g.pixel(dx, row) {
                        self.pixel(left + dx as i32, y + row as i32, color);
                    }
                }
            }
            column += g.cells as i32;
        }
    }

    /// A string (file names, labels).
    pub fn label(&mut self, x: i32, y: i32, text: &str, max: i32, color: u32) {
        self.text(x, y, text.chars(), max, color);
    }

    pub fn button(&mut self, r: Rect, text: &str, color: u32) {
        self.fill(r, color);
        self.frame(r, 0x404040);
        let length = (text::columns(text) as i32).min((r.w - 4) / 8);
        self.label(r.x + (r.w - length * 8) / 2, r.y + (r.h - 16) / 2, text, length, BLACK);
    }

    /// The whole picture from `pixels` (as many as fit; a wallpaper of the canvas size).
    pub fn copy_all(&mut self, pixels: &[u32]) {
        let n = pixels.len().min(self.back.len());
        self.back[..n].copy_from_slice(&pixels[..n]);
    }

    /// One row of a program's window.
    pub fn blit_row(&mut self, x: i32, y: i32, row: &[u32]) {
        let c = self.clip;
        if y < c.y || y >= c.y + c.h {
            return;
        }
        let from = (c.x - x).max(0) as usize;
        let to = row.len().min((c.x + c.w - x).max(0) as usize);
        if from < to {
            let start = (y * self.width + x) as usize;
            self.back[start + from..start + to].copy_from_slice(&row[from..to]);
        }
    }

    /// Hands the finished frame to the render thread.
    pub fn present(&mut self) {
        self.screen.show(&self.back);
    }
}

/// The width of a push button that shows any of `labels`: `min`, or wider where a translation needs it.
pub fn button_width(min: i32, labels: &[&str]) -> i32 {
    labels.iter().map(|s| text::columns(s) as i32 * 8 + 8).fold(min, i32::max)
}

/// Buttons of these widths side by side from `x`, a gap between them.
pub fn button_row<const N: usize>(mut x: i32, y: i32, widths: [i32; N]) -> [Rect; N] {
    widths.map(|w| {
        let r = Rect::new(x, y, w, 20);
        x += w + 4;
        r
    })
}
