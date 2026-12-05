//! Framebuffer text console, mirrored to COM1. Draws into a RAM shadow buffer
//! (once the heap exists) so video memory is never read. Text is CP437.

use crate::sync::Lock;
use alloc::vec::Vec;
use core::fmt;

static FONT: &[u8; 4096] = include_bytes!("font8x16.bin");

pub const LIGHT_GREY: u32 = 0xAAAAAA;
pub const LIGHT_GREEN: u32 = 0x55FF55;
pub const WHITE: u32 = 0xFFFFFF;
pub const BLUE: u32 = 0x0000AA;
pub const RED: u32 = 0xAA0000;
pub const BLACK: u32 = 0;
const CAPTURE_LIMIT: usize = 64 * 1024;

pub struct Console {
    fb: *mut u32,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    shadow: Vec<u32>,
    cx: usize,
    cy: usize,
    fg: u32,
    bg: u32,
    /// While the desktop runs: output is collected here instead of drawn.
    capture: Option<Vec<u8>>,
}

unsafe impl Send for Console {}

pub static CONSOLE: Lock<Console> = Lock::new(Console {
    fb: core::ptr::null_mut(),
    width: 0,
    height: 0,
    stride: 0,
    bgr: true,
    shadow: Vec::new(),
    cx: 0,
    cy: 0,
    fg: LIGHT_GREY,
    bg: BLACK,
    capture: None,
});

impl Console {
    fn pixel(&self, rgb: u32) -> u32 {
        if self.bgr { rgb } else { (rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16 & 0xFF) }
    }

    fn set(&mut self, x: usize, y: usize, value: u32) {
        let at = y * self.stride + x;
        if let Some(p) = self.shadow.get_mut(at) {
            *p = value;
        }
        unsafe { self.fb.add(at).write_volatile(value) }
    }

    fn fill(&mut self, y0: usize, y1: usize) {
        let value = self.pixel(self.bg);
        for y in y0..y1 {
            for x in 0..self.width {
                self.set(x, y, value);
            }
        }
    }

    fn glyph(&mut self, c: u8, underline: bool) {
        let (fg, bg) = (self.pixel(self.fg), self.pixel(self.bg));
        let (x0, y0) = (self.cx * 8, self.cy * 16);
        for y in 0..16 {
            let mut bits = FONT[c as usize * 16 + y];
            if underline && y >= 14 {
                bits = 0xFF;
            }
            for x in 0..8 {
                self.set(x0 + x, y0 + y, if bits & (0x80 >> x) != 0 { fg } else { bg });
            }
        }
    }

    fn restore(&mut self) {
        if !self.shadow.is_empty() {
            unsafe { core::ptr::copy_nonoverlapping(self.shadow.as_ptr(), self.fb, self.shadow.len()) }
        }
    }

    fn newline(&mut self) {
        self.cx = 0;
        self.cy += 1;
        let rows = self.height / 16;
        if self.cy < rows {
            return;
        }
        self.cy = rows - 1;
        let line = 16 * self.stride;
        if self.shadow.is_empty() {
            self.cy = 0; // no shadow yet: wrap instead of reading video memory
            self.fill(0, self.height);
            return;
        }
        self.shadow.copy_within(line..rows * line, 0);
        let kept = (rows - 1) * line;
        unsafe { core::ptr::copy_nonoverlapping(self.shadow.as_ptr(), self.fb, kept) }
        self.fill((rows - 1) * 16, rows * 16);
    }

    fn collect(&mut self, c: u8) -> bool {
        let Some(capture) = &mut self.capture else { return false };
        if capture.len() >= CAPTURE_LIMIT {
            capture.drain(..CAPTURE_LIMIT / 2); // only the newest output matters
        }
        capture.push(c);
        true
    }

    pub fn clear(&mut self) {
        if self.collect(0x0C) {
            return;
        }
        self.cx = 0;
        self.cy = 0;
        if !self.fb.is_null() {
            self.fill(0, self.height);
            self.glyph(b' ', true);
        }
    }

    pub fn put(&mut self, c: u8) {
        if c == b'\n' {
            crate::serial::put(b'\r');
        }
        crate::serial::put(c);
        if c == 8 {
            crate::serial::put(b' ');
            crate::serial::put(8);
        }
        if self.collect(c) || self.fb.is_null() {
            return;
        }
        self.glyph(b' ', false); // remove cursor
        match c {
            b'\n' => self.newline(),
            8 => {
                if self.cx > 0 {
                    self.cx -= 1;
                } else if self.cy > 0 {
                    self.cy -= 1;
                    self.cx = self.width / 8 - 1;
                }
            }
            _ => {
                self.glyph(c, false);
                self.cx += 1;
                if self.cx >= self.width / 8 {
                    self.newline();
                }
            }
        }
        self.glyph(b' ', true);
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.put(crate::text::to_cp437(c));
        }
        Ok(())
    }
}

pub fn init(fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) {
    let mut c = CONSOLE.lock();
    c.fb = fb;
    c.width = width;
    c.height = height;
    c.stride = stride;
    c.bgr = bgr;
    c.clear();
}

/// Call once the heap works: allocates the shadow buffer and clears the screen.
pub fn enable_shadow() {
    let mut c = CONSOLE.lock();
    let size = c.stride * c.height;
    c.shadow = alloc::vec![0; size];
    c.clear();
}

pub fn set_color(fg: u32, bg: u32) {
    let mut c = CONSOLE.lock();
    c.fg = fg;
    c.bg = bg;
    // A red background announces a panic or fatal exception: it must be seen.
    if bg == RED && c.capture.is_some() {
        core::mem::forget(c.capture.take()); // the heap may be what failed
        c.restore();
    }
}

/// (video memory, width, height, stride, BGR), once there is a shadow buffer.
pub fn framebuffer() -> Option<(*mut u32, usize, usize, usize, bool)> {
    let c = CONSOLE.lock();
    (!c.fb.is_null() && !c.shadow.is_empty()).then(|| (c.fb, c.width, c.height, c.stride, c.bgr))
}

/// Stops drawing text (the serial mirror continues) until `end_capture`.
pub fn start_capture() {
    CONSOLE.lock().capture = Some(Vec::new());
}

/// Output since the last call, CP437; 0x0C means "clear".
pub fn take_capture() -> Vec<u8> {
    CONSOLE.lock().capture.as_mut().map(core::mem::take).unwrap_or_default()
}

/// Back to text mode: shows the screen as it was.
pub fn end_capture() {
    let mut c = CONSOLE.lock();
    c.capture = None;
    c.restore();
}

pub fn put(byte: u8) {
    CONSOLE.lock().put(byte);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::console::CONSOLE.lock(), $($arg)*);
    }};
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}
