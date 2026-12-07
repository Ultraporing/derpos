//! The right end of the taskbar: keyboard layout, date and time. The clock is read once a second; the canvas
//! writes only the pixels that changed to video memory, so the tick costs a few glyphs, not a screen.

use super::draw::{BLACK, Canvas, Rect};
use alloc::format;
use alloc::string::String;

const LAYOUT_W: i32 = 30;
const DATE_W: i32 = 10 * 8;
const TIME_W: i32 = 8 * 8;
const GAP: i32 = 10;
/// Width of the whole tray including the margin at the right edge.
pub const WIDTH: i32 = LAYOUT_W + GAP + DATE_W + GAP + TIME_W + 2 * GAP;

/// Two-letter code of the active keyboard layout. A constant until the keymap module is wired in.
pub fn layout_code() -> &'static str {
    "EN"
}

/// Year, month, day, hour, minute, second of the wall clock.
/// This reads the RTC as UTC; it is replaced by `clock::local_time()` when that lands.
fn now() -> Option<(u32, u32, u32, u32, u32, u32)> {
    match crate::clock::unix_time() {
        0 => None,
        t => Some(crate::clock::civil(t)),
    }
}

/// The time of day "HH:MM:SS" and the date "YYYY-MM-DD" (dashes if the clock does not work), from one read of
/// the clock.
pub fn clock_text() -> (String, String) {
    match now() {
        Some((y, mo, d, h, m, s)) => (format!("{h:02}:{m:02}:{s:02}"), format!("{y:04}-{mo:02}-{d:02}")),
        None => (String::from("--:--:--"), String::from("----------")),
    }
}

pub struct Tray {
    second: u64, // the second of uptime the texts were read in
    time: String,
    date: String,
}

impl Tray {
    pub fn new() -> Tray {
        Tray { second: u64::MAX, time: String::new(), date: String::new() }
    }

    /// Reads the clock again if `second` (uptime) is a new one. True if the text changed.
    pub fn update(&mut self, second: u64) -> bool {
        if core::mem::replace(&mut self.second, second) == second {
            return false;
        }
        let (time, date) = clock_text();
        let changed = time != self.time;
        self.time = time;
        self.date = date;
        changed
    }

    pub fn time(&self) -> &str {
        &self.time
    }

    pub fn date(&self) -> &str {
        &self.date
    }

    /// The keyboard layout button; a click will cycle the layouts.
    pub fn layout_button(bar: Rect) -> Rect {
        Rect::new(bar.x + bar.w - WIDTH + GAP, bar.y + 4, LAYOUT_W, bar.h - 8)
    }

    pub fn draw(&self, canvas: &mut Canvas, bar: Rect, hover: bool, pressed: bool) {
        let button = Self::layout_button(bar);
        let color = if pressed {
            0x90A8D0
        } else if hover {
            0xF4F4F4
        } else {
            0xE0E0E0
        };
        canvas.button(button, layout_code(), color);
        let (date_x, time_x) = (button.x + LAYOUT_W + GAP, button.x + LAYOUT_W + GAP + DATE_W + GAP);
        let y = bar.y + (bar.h - 16) / 2 + 1;
        canvas.label(date_x, y, &self.date, 10, BLACK);
        canvas.label(time_x, y, &self.time, 8, BLACK);
    }
}
