//! The right end of the taskbar: keyboard layout, date and time. The clock is read once a second; the canvas
//! writes only the pixels that changed to video memory, so the tick costs a few glyphs, not a screen.

use super::draw::{BLACK, Canvas, Rect};
use alloc::string::String;

const LAYOUT_W: i32 = 30;
const DATE_W: i32 = 10 * 8;
const TIME_W: i32 = 11 * 8; // "12:05:09 PM" is the longest
const GAP: i32 = 10;
/// Width of the whole tray including the margin at the right edge.
pub const WIDTH: i32 = LAYOUT_W + GAP + DATE_W + GAP + TIME_W + 2 * GAP;

/// Two-letter code of the active keyboard layout.
pub fn layout_code() -> &'static str {
    crate::keymap::current_code()
}

/// The time of day and the date as the settings want them (local time, region format, 24 h or AM/PM), from one
/// read of the clock (dashes if the clock does not work). The tray shows seconds, so they are always on here.
pub fn clock_text() -> (String, String) {
    match crate::clock::local::local_time() {
        Some((civil, _)) => {
            let settings = crate::settings::Settings { show_seconds: true, ..crate::settings::get() };
            (crate::settings::time_text(&settings, &civil), crate::settings::date_text(&settings, &civil))
        }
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
        let color = if pressed && hover {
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
