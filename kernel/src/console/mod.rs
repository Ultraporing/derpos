//! Framebuffer text console; console 1 is mirrored to COM1. Draws into a RAM shadow buffer (once the heap exists)
//! so video memory is never read. Text is Unicode. There are up to six consoles (`vt`): output goes to the console
//! of the thread that prints (`task::console`), only the one on the screen is drawn into video memory.

mod bytes;
mod vt;

pub use bytes::{text_from_bytes, text_to_bytes};
pub use vt::CONSOLES;

use crate::screen;
use crate::sync::Lock;
use crate::text::{self, Glyph};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use bytes::RAW_BASE;
use core::fmt;

pub const LIGHT_GREY: u32 = 0xAAAAAA;
pub const LIGHT_GREEN: u32 = 0x55FF55;
pub const WHITE: u32 = 0xFFFFFF;
pub const BLUE: u32 = 0x0000AA;
pub const RED: u32 = 0xAA0000;
pub const BLACK: u32 = 0;
const CAPTURE_LIMIT: usize = 64 * 1024;
const MAX_ROWS: usize = 256;

pub struct Console {
    fb: *mut u32,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    /// `width` and `height` are the upright picture; these two are the screen.
    screen: (usize, usize),
    mode: screen::Mode,
    /// The upright picture, `pitch()` pixels a row.
    shadow: Vec<u32>,
    cx: usize,
    cy: usize,
    /// Where each wrapped row ended: one short if a wide character did not fit.
    row_end: [u16; MAX_ROWS],
    fg: u32,
    bg: u32,
    /// While the desktop runs: output is collected here instead of drawn.
    capture: Option<Vec<char>>,
    redirect: Option<String>, // a shell pipe or `>` collects the output here
    /// Which desktop terminal the output being printed belongs to (NO_TERMINAL: the one in use).
    tag: u8,
    last_tag: u8,
    /// The characters of the screen rows, and the lines that scrolled off the top.
    text: Vec<Vec<char>>,
    back: VecDeque<String>,
    /// Rows of the screen written since `take_dirty`: the first and one past the last.
    dirty: (usize, usize),
    /// The firmware's framebuffer (address, width, height, stride, BGR), for going back to it.
    firmware: (*mut u32, usize, usize, usize, bool),
    /// The consoles that are not on the screen (None: not started).
    vts: [Option<vt::Vt>; CONSOLES],
    /// The console on the screen, and the one whose state the fields above hold.
    shown: u8,
    drawing: u8,
    /// Lines the screen is scrolled back (Shift+PgUp).
    view: usize,
}

unsafe impl Send for Console {}

pub static CONSOLE: Lock<Console> = Lock::new(Console {
    fb: core::ptr::null_mut(),
    width: 0,
    height: 0,
    stride: 0,
    bgr: true,
    screen: (0, 0),
    mode: screen::Mode::PLAIN,
    shadow: Vec::new(),
    cx: 0,
    cy: 0,
    row_end: [0; MAX_ROWS],
    fg: LIGHT_GREY,
    bg: BLACK,
    capture: None,
    redirect: None,
    tag: NO_TERMINAL,
    last_tag: NO_TERMINAL,
    text: Vec::new(),
    back: VecDeque::new(),
    dirty: (usize::MAX, 0),
    firmware: (core::ptr::null_mut(), 0, 0, 0, true),
    vts: [const { None }; CONSOLES],
    shown: 0,
    drawing: 0,
    view: 0,
});

impl Console {
    fn pixel(&self, rgb: u32) -> u32 {
        if self.bgr { rgb } else { (rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16 & 0xFF) }
    }

    fn set(&mut self, x: usize, y: usize, value: u32) {
        let at = y * self.pitch() + x;
        if let Some(p) = self.shadow.get_mut(at) {
            *p = value;
        }
        if self.offscreen() {
            return;
        }
        let (fb, stride) = (self.fb, self.stride);
        let (mut top, mut bottom) = self.dirty;
        self.mode.cover(x, y, self.screen.0, self.screen.1, |px, py| {
            unsafe { fb.add(py * stride + px).write_volatile(value) };
            (top, bottom) = (top.min(py), bottom.max(py + 1));
        });
        self.dirty = (top, bottom);
    }

    fn pitch(&self) -> usize {
        if self.mode == screen::Mode::PLAIN { self.stride } else { self.width }
    }

    /// Copies the first `rows` rows of the shadow to the screen (all of them when the picture is turned or zoomed, so
    /// that video memory is still written in its own order).
    fn show(&mut self, rows: usize) {
        if self.offscreen() || self.fb.is_null() {
            return;
        }
        self.dirty = (0, self.screen.1);
        if self.mode == screen::Mode::PLAIN {
            let count = (rows * self.stride).min(self.shadow.len());
            unsafe { core::ptr::copy_nonoverlapping(self.shadow.as_ptr(), self.fb, count) }
            return;
        }
        let (width, height) = self.screen;
        for py in 0..height {
            for px in 0..width {
                let (x, y) = self.mode.source(px, py, width, height);
                let value = self.shadow[y * self.width + x];
                unsafe { self.fb.add(py * self.stride + px).write_volatile(value) }
            }
        }
    }

    /// Lays the text out for another orientation or zoom, keeping what fits and the line of the cursor.
    /// `old_pitch`: of the shadow as it is.
    fn lay_out(&mut self, mode: screen::Mode, old_pitch: usize) {
        let (width, height) = mode.picture(self.screen.0, self.screen.1);
        if self.shadow.is_empty() || width < 8 || height < 16 {
            return;
        }
        let (old_width, old_height) = (self.width, self.height);
        let old = core::mem::take(&mut self.shadow);
        (self.mode, self.width, self.height) = (mode, width, height);
        let pitch = self.pitch();
        let background = self.pixel(self.bg);
        self.shadow = alloc::vec![background; pitch * height];
        let skipped = (self.cy + 1).saturating_sub(height / 16);
        for y in 0..height.min(old_height.saturating_sub(skipped * 16)) {
            let from = (y + skipped * 16) * old_pitch;
            let count = width.min(old_width);
            self.shadow[y * pitch..y * pitch + count].copy_from_slice(&old[from..from + count]);
        }
        self.scrolled(skipped);
        self.cy -= skipped;
        self.cx = self.cx.min(width / 8 - 1);
        self.row_end = [0; MAX_ROWS];
        if self.capture.is_none() && !self.fb.is_null() && !self.offscreen() {
            for at in 0..self.stride * self.screen.1 {
                unsafe { self.fb.add(at).write_volatile(background) }
            }
            self.show(height);
        }
    }

    /// Other video memory: the text stays, laid out for the new size. A null `fb` leaves only the serial port.
    fn switch(&mut self, fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) {
        let old_pitch = self.pitch();
        if bgr != self.bgr {
            // the shadow holds the pixels as the old screen wanted them
            for p in &mut self.shadow {
                *p = (*p & 0xFF) << 16 | (*p & 0xFF00) | (*p >> 16 & 0xFF);
            }
            self.swap_colors_waiting();
        }
        (self.fb, self.screen, self.stride, self.bgr) = (fb, (width, height), stride, bgr);
        if fb.is_null() {
            return;
        }
        if self.shadow.is_empty() {
            // the firmware had no framebuffer: the first picture
            (self.width, self.height) = self.mode.picture(width, height);
            self.shadow = alloc::vec![self.pixel(self.bg); self.pitch() * self.height];
            (self.cx, self.cy) = (0, 0);
            if self.capture.is_none() {
                self.show(self.height);
            }
            return;
        }
        self.lay_out_all(self.mode, old_pitch);
    }

    fn fill(&mut self, y0: usize, y1: usize) {
        let value = self.pixel(self.bg);
        for y in y0..y1 {
            for x in 0..self.width {
                self.set(x, y, value);
            }
        }
    }

    /// Draws a character cell by cell at the cursor.
    fn draw(&mut self, g: &Glyph, underline: bool) {
        let (fg, bg) = (self.pixel(self.fg), self.pixel(self.bg));
        let (x0, y0) = (self.cx * 8, self.cy * 16);
        for y in 0..16 {
            for x in 0..g.cells * 8 {
                let set = (underline && y >= 14) || g.pixel(x, y);
                self.set(x0 + x, y0 + y, if set { fg } else { bg });
            }
        }
    }

    fn blank(&mut self, underline: bool) {
        self.draw(&text::glyph(' '), underline);
    }

    /// Adds a combining mark to the character left of the cursor.
    fn overlay(&mut self, g: &Glyph) {
        let (end, row) = if self.cx > 0 {
            (self.cx * 8, self.cy)
        } else if self.cy > 0 {
            (self.end_of_row(self.cy - 1) * 8, self.cy - 1)
        } else {
            return;
        };
        let fg = self.pixel(self.fg);
        for y in 0..16 {
            for x in 0..g.width() {
                let Some(at) = (end + x).checked_sub(g.shift) else { continue };
                if g.pixel(x, y) && at < self.width {
                    self.set(at, row * 16 + y, fg);
                }
            }
        }
    }

    /// Columns used in a row the cursor has left.
    fn end_of_row(&self, row: usize) -> usize {
        let columns = self.width / 8;
        match self.row_end.get(row) {
            Some(&n) if n > 0 => (n as usize).min(columns),
            _ => columns,
        }
    }

    fn restore(&mut self) {
        if !self.shadow.is_empty() {
            self.view = 0;
            self.show(self.height);
        }
    }

    fn newline(&mut self) {
        if let Some(end) = self.row_end.get_mut(self.cy) {
            *end = self.cx as u16;
        }
        self.cx = 0;
        self.cy += 1;
        let rows = self.height / 16;
        if self.cy < rows {
            return;
        }
        self.cy = rows - 1;
        let line = 16 * self.pitch();
        if self.shadow.is_empty() {
            self.cy = 0; // no shadow yet: wrap instead of reading video memory
            self.fill(0, self.height);
            return;
        }
        self.scrolled(1);
        self.shadow.copy_within(line..rows * line, 0);
        self.row_end.copy_within(1.., 0);
        self.show((rows - 1) * 16);
        self.fill((rows - 1) * 16, rows * 16);
    }

    fn collect(&mut self, c: char) -> bool {
        let Some(capture) = &mut self.capture else { return false };
        if capture.len() >= CAPTURE_LIMIT {
            capture.drain(..CAPTURE_LIMIT / 2); // only the newest output matters
        }
        if self.tag != self.last_tag {
            self.last_tag = self.tag;
            capture.push(char::from_u32(TAG_BASE + self.tag as u32).unwrap_or('?'));
        }
        capture.push(c);
        true
    }

    fn clear_screen(&mut self) {
        if self.collect('\x0C') {
            return;
        }
        self.end_view();
        self.cx = 0;
        self.cy = 0;
        self.text.clear();
        if !self.fb.is_null() {
            self.fill(0, self.height);
            self.blank(true);
        }
    }

    /// Prints one character. '\x08' erases one column.
    fn put(&mut self, c: char) {
        // a raw byte: kept as it is when output is collected for `>` or a pipe, else shown as its meaning
        let c = match c as u32 {
            RAW_BASE..=0xF7FF if self.redirect.is_some() => {
                self.redirect.as_mut().map(|out| out.push(c));
                return;
            }
            n @ RAW_BASE..=0xF7FF => match (n - RAW_BASE) as u8 {
                b @ (b'\t' | b'\r' | 8) => b as char,
                0x80.. | 0..=31 | 127 => '\u{FFFD}',
                b => b as char,
            },
            _ => c,
        };
        let c = match c {
            '\n' | '\x08' => c,
            '\t' => ' ',
            '\r' => return,
            c if c.is_control() => '\u{FFFD}',
            c => c,
        };
        if let Some(out) = &mut self.redirect {
            if c == '\x08' {
                out.pop();
            } else {
                out.push(c);
            }
            return;
        }
        // the serial port and the test log belong to console 1; a crash is mirrored from any console
        if self.drawing == 0 || self.bg == RED {
            match c {
                '\n' => {
                    crate::serial::put(b'\r');
                    crate::serial::put(b'\n');
                }
                '\x08' => [8, b' ', 8].into_iter().for_each(crate::serial::put),
                c => crate::serial::put_char(c),
            }
        }
        if self.drawing == 0 {
            crate::testlog::record(c);
        }
        if self.collect(c) || self.fb.is_null() {
            return;
        }
        self.end_view();
        self.blank(false); // remove cursor
        match c {
            '\n' => self.newline(),
            '\x08' => {
                if self.cx > 0 {
                    self.cx -= 1;
                } else if self.cy > 0 {
                    self.cy -= 1;
                    self.cx = self.end_of_row(self.cy).saturating_sub(1);
                }
                self.note(' ', 1);
            }
            _ => {
                let g = text::glyph(c);
                if g.cells == 0 {
                    self.overlay(&g);
                } else {
                    if self.cx + g.cells > self.width / 8 {
                        self.newline(); // a wide character in the last column
                    }
                    self.draw(&g, false);
                    self.note(c, g.cells);
                    self.cx += g.cells;
                    if self.cx >= self.width / 8 {
                        self.newline();
                    }
                }
            }
        }
        self.blank(true);
    }
}

/// `print!` writes here: to the console of the thread that prints.
impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.on(crate::task::console(), |c| s.chars().for_each(|ch| c.put(ch)));
        Ok(())
    }
}

/// Runs `job` on the state of the caller's console.
fn mine<R>(job: impl FnOnce(&mut Console) -> R) -> R {
    let mut c = CONSOLE.lock();
    c.on(crate::task::console(), job)
}

pub fn init(fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) {
    let mut c = CONSOLE.lock();
    c.fb = fb;
    c.width = width;
    c.height = height;
    c.screen = (width, height);
    c.stride = stride;
    c.bgr = bgr;
    c.firmware = (fb, width, height, stride, bgr);
    c.clear_screen();
}

/// Call once the heap works: allocates the shadow buffer and clears the screen.
pub fn enable_shadow() {
    let mut c = CONSOLE.lock();
    let size = c.stride * c.height;
    c.shadow = alloc::vec![0; size];
    c.clear_screen();
}

pub fn print_str(text: &str) {
    use fmt::Write;
    let _ = CONSOLE.lock().write_str(text);
}

/// Clears the screen of the caller's console.
pub fn clear() {
    mine(Console::clear_screen);
}

/// Clears the screen of the caller's console and forgets its scrollback (the duress wipe).
pub fn wipe() {
    mine(|c| {
        c.clear_screen();
        c.back.clear();
    });
}

pub fn set_color(fg: u32, bg: u32) {
    let mut c = CONSOLE.lock();
    let vt = crate::task::console();
    // A red background announces a panic or fatal exception: it must be seen, on whichever console it happened.
    if bg == RED && vt != c.shown && !c.offscreen() {
        if c.capture.is_some() {
            core::mem::forget(c.capture.take()); // the heap may be what failed
        }
        c.show_vt(vt);
    }
    c.on(vt, |c| {
        c.fg = fg;
        c.bg = bg;
        if bg == RED && c.capture.is_some() {
            core::mem::forget(c.capture.take());
            c.restore();
        }
    });
}

/// For `screen::set`.
pub fn lay_out(mode: screen::Mode) {
    let mut c = CONSOLE.lock();
    let pitch = c.pitch();
    c.lay_out_all(mode, pitch);
}

/// Moves the console to other video memory (a display device's picture, or another size of it), keeping the text.
pub fn use_framebuffer(fb: *mut u32, width: usize, height: usize, stride: usize, bgr: bool) {
    CONSOLE.lock().switch(fb, width, height, stride, bgr);
}

/// Back to the firmware's framebuffer (after a display device failed).
pub fn use_firmware_framebuffer() {
    let mut c = CONSOLE.lock();
    let (fb, width, height, stride, bgr) = c.firmware;
    c.switch(fb, width, height, stride, bgr);
}

/// The rows of the screen written since the last call (first, one past the last); empty if none.
pub fn take_dirty() -> (usize, usize) {
    core::mem::replace(&mut CONSOLE.lock().dirty, (usize::MAX, 0))
}

/// Draws the text screen again from its shadow copy (after a program used the frame buffer).
pub fn repaint() {
    CONSOLE.lock().restore();
}

/// (video memory, width and height of the screen, stride, BGR), once there is a shadow buffer.
pub fn framebuffer() -> Option<(*mut u32, usize, usize, usize, bool)> {
    let c = CONSOLE.lock();
    (!c.fb.is_null() && !c.shadow.is_empty()).then(|| (c.fb, c.screen.0, c.screen.1, c.stride, c.bgr))
}

/// From now on output is collected as text instead of shown, until `redirect_end`.
pub fn redirect_start() {
    mine(|c| c.redirect = Some(String::new()));
}

pub fn redirect_end() -> String {
    mine(|c| c.redirect.take().unwrap_or_default())
}

pub fn capturing() -> bool {
    mine(|c| c.capture.is_some())
}

/// Stops drawing text (the serial mirror continues) until `end_capture`.
pub fn start_capture() {
    mine(|c| c.capture = Some(Vec::new()));
}

/// Output since the last call; '\x0C' means "clear".
pub fn take_capture() -> Vec<char> {
    mine(|c| {
        c.last_tag = NO_TERMINAL; // every chunk starts at the terminal in use
        c.capture.as_mut().map(core::mem::take).unwrap_or_default()
    })
}

/// Text rows of the screen.
pub fn rows() -> usize {
    CONSOLE.lock().height / 16
}

/// Text columns of the screen.
pub fn cols() -> usize {
    CONSOLE.lock().width / 8
}

/// Moves the cursor to a cell for a full-screen program (`edit`, `less`): the underline is drawn over what is
/// there. The cell the cursor leaves must be an empty one (the program draws a whole screen first).
pub fn goto(col: usize, row: usize) {
    mine(|c| {
        if c.fb.is_null() || c.shadow.is_empty() || c.capture.is_some() {
            return;
        }
        c.blank(false);
        c.cx = col.min((c.width / 8).saturating_sub(1));
        c.cy = row.min((c.height / 16).saturating_sub(1));
        let (fg, x0, y0) = (c.pixel(c.fg), c.cx * 8, c.cy * 16);
        for y in 14..16 {
            for x in 0..8 {
                c.set(x0 + x, y0 + y, fg);
            }
        }
    });
}

/// No particular terminal.
pub const NO_TERMINAL: u8 = 255;
/// In the captured text, a character from here on says: what follows is for terminal `c - TAG_BASE`.
pub const TAG_BASE: u32 = 0xE100;

static ORIGIN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(NO_TERMINAL);

/// The desktop terminal that runs the command now; programs started in the background remember it.
pub fn set_origin(terminal: u8) {
    ORIGIN.store(terminal, core::sync::atomic::Ordering::Relaxed);
}

pub fn origin() -> u8 {
    ORIGIN.load(core::sync::atomic::Ordering::Relaxed)
}

/// Prints text that belongs to a desktop terminal (the output of a background program).
pub fn print_for(terminal: u8, text: &str) {
    print_to(None, terminal, text);
}

/// Prints text for console `vt` (None: the caller's), or for a desktop terminal: that goes to the desktop, which
/// runs on the console on the screen. For output made by a thread of another console (the input thread's `^C`).
pub fn print_to(vt: Option<u8>, terminal: u8, text: &str) {
    let mut c = CONSOLE.lock();
    let vt = match vt {
        _ if terminal != NO_TERMINAL && c.capture.is_some() => c.shown,
        Some(vt) => vt,
        None => crate::task::console(),
    };
    c.on(vt, |c| {
        c.tag = terminal;
        text.chars().for_each(|ch| c.put(ch));
        c.tag = NO_TERMINAL;
    });
}

/// Back to text mode: shows the screen as it was.
pub fn end_capture() {
    mine(|c| {
        c.capture = None;
        c.restore();
    });
}

pub fn put(c: char) {
    mine(|console| console.put(c));
}

/// Erases a character that took `cells` columns.
pub fn erase(cells: usize) {
    (0..cells).for_each(|_| put('\x08'));
}

/// The console on the screen (0 is console 1).
pub fn shown() -> u8 {
    CONSOLE.lock().shown
}

/// Has console `vt` been started (it has a screen of its own)?
pub fn started(vt: u8) -> bool {
    CONSOLE.lock().started(vt)
}

/// Puts console `vt` on the screen. Not while a desktop runs: it owns the screen until Ctrl+Alt+Q.
pub fn switch_to(vt: u8) -> Result<(), &'static str> {
    let mut c = CONSOLE.lock();
    if vt as usize >= CONSOLES {
        return Err("there are consoles 1 to 6");
    }
    if c.capture.is_some() {
        return Err("the desktop runs on this console: Ctrl+Alt+Q first");
    }
    c.show_vt(vt);
    Ok(())
}

/// Scrolls the screen back (`lines` > 0) or forward through the lines that went off the top.
pub fn scroll(lines: isize) {
    CONSOLE.lock().scroll_view(lines);
}

/// Text rows of the screen of the caller's console that scrolled back, for `tty`.
pub fn scrollback_lines() -> usize {
    mine(|c| c.back.len())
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
