//! Double-buffered drawing: everything is composed in RAM, then only the pixels
//! that changed are written to video memory. Colors are 0xRRGGBB, text CP437.

use alloc::vec::Vec;

static FONT: &[u8; 4096] = include_bytes!("../font8x16.bin");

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

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    back: Vec<u32>,
    front: Vec<u32>, // what video memory holds
    fb: *mut u32,
    stride: usize,
    bgr: bool,
}

// '#' outline, '.' fill
const CURSOR: [&[u8]; 19] = [
    b"#", b"##", b"#.#", b"#..#", b"#...#", b"#....#", b"#.....#", b"#......#", b"#.......#", b"#........#",
    b"#.....#####", b"#..#..#", b"#.# #..#", b"##  #..#", b"#    #..#", b"     #..#", b"      #..#",
    b"      #..#", b"       ##",
];

impl Canvas {
    /// `fb` must point to `stride * height` pixels of video memory.
    pub unsafe fn new(fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) -> Canvas {
        Canvas {
            width: width as i32,
            height: height as i32,
            back: alloc::vec![0; width * height],
            front: alloc::vec![u32::MAX; width * height], // no color: the first frame writes all
            fb,
            stride,
            bgr,
        }
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let (x0, x1) = (r.x.max(0), (r.x + r.w).min(self.width));
        if x0 >= x1 {
            return;
        }
        for y in r.y.max(0)..(r.y + r.h).min(self.height) {
            let row = (y * self.width) as usize;
            self.back[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }

    pub fn frame(&mut self, r: Rect, color: u32) {
        self.fill(Rect::new(r.x, r.y, r.w, 1), color);
        self.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), color);
        self.fill(Rect::new(r.x, r.y, 1, r.h), color);
        self.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), color);
    }

    fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && x < self.width && y < self.height {
            self.back[(y * self.width + x) as usize] = color;
        }
    }

    /// CP437 text with transparent background, cut off after `max` characters.
    pub fn text(&mut self, x: i32, y: i32, text: impl IntoIterator<Item = u8>, max: i32, color: u32) {
        for (n, c) in text.into_iter().take(max.max(0) as usize).enumerate() {
            let x = x + n as i32 * 8;
            for row in 0..16 {
                let bits = FONT[c as usize * 16 + row];
                for column in 0..8 {
                    if bits & (0x80 >> column) != 0 {
                        self.pixel(x + column, y + row as i32, color);
                    }
                }
            }
        }
    }

    /// UTF-8 text (file names, labels).
    pub fn label(&mut self, x: i32, y: i32, text: &str, max: i32, color: u32) {
        self.text(x, y, text.chars().map(crate::text::to_cp437), max, color);
    }

    pub fn button(&mut self, r: Rect, text: &str, color: u32) {
        self.fill(r, color);
        self.frame(r, 0x404040);
        let length = (text.chars().count() as i32).min((r.w - 4) / 8);
        self.label(r.x + (r.w - length * 8) / 2, r.y + (r.h - 16) / 2, text, length, BLACK);
    }

    /// A button showing one CP437 character (arrows).
    pub fn glyph_button(&mut self, r: Rect, glyph: u8) {
        self.button(r, "", 0xF0F0F0);
        self.text(r.x + (r.w - 8) / 2, r.y + (r.h - 16) / 2, [glyph], 1, BLACK);
    }

    pub fn cursor(&mut self, x: i32, y: i32) {
        for (row, line) in CURSOR.iter().enumerate() {
            for (column, &c) in line.iter().enumerate() {
                if c != b' ' {
                    self.pixel(x + column as i32, y + row as i32, if c == b'#' { BLACK } else { WHITE });
                }
            }
        }
    }

    pub fn present(&mut self) {
        let width = self.width as usize;
        for y in 0..self.height as usize {
            let row = y * width..(y + 1) * width;
            if self.back[row.clone()] == self.front[row] {
                continue;
            }
            for x in 0..width {
                let color = self.back[y * width + x];
                if color != self.front[y * width + x] {
                    self.front[y * width + x] = color;
                    let value = if self.bgr { color } else { (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF) };
                    unsafe { self.fb.add(y * self.stride + x).write_volatile(value) }
                }
            }
        }
    }
}
