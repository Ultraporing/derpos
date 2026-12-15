//! The right end of the taskbar: keyboard layout, date and time. The clock is read once a second; the canvas
//! writes only the pixels that changed to video memory, so the tick costs a few glyphs, not a screen.

use super::draw::{BLACK, Canvas, Rect};
use alloc::string::String;

const LAYOUT_W: i32 = 30;
const DATE_W: i32 = 18 * 8; // "Mon 07.12.2026 W50" is the longest
const TIME_W: i32 = 11 * 8; // "12:05:09 PM" is the longest
const GAP: i32 = 10;
/// Width of the whole tray including the margin at the right edge.
pub const WIDTH: i32 = LAYOUT_W + GAP + DATE_W + GAP + TIME_W + 2 * GAP;

/// Two-letter code of the active keyboard layout.
pub fn layout_code() -> &'static str {
    crate::keymap::current_code()
}

/// The time of day and the date as the settings want them (local time, region format, 24 h or AM/PM), from one
/// read of the clock (dashes if the clock does not work). The weekday, the date, the week number and the seconds
/// are shown as the Settings app has them.
pub fn clock_text() -> (String, String) {
    match crate::clock::local::local_time() {
        Some((civil, _)) => {
            let settings = crate::settings::get();
            (crate::settings::time_text(&settings, &civil), crate::settings::date_line(&settings, &civil))
        }
        None => (String::from("--:--"), String::from("----------")),
    }
}

pub struct Tray {
    second: u64,  // the second of uptime the texts were read in
    changes: u32, // the settings generation they were made for
    time: String,
    date: String,
    /// A recording runs (`hda::RECORDING`): the layout button shows a red REC instead.
    recording: bool,
}

impl Tray {
    pub fn new() -> Tray {
        Tray { second: u64::MAX, changes: u32::MAX, time: String::new(), date: String::new(), recording: false }
    }

    /// A recording started or ended since the last look (then the tray must be drawn again).
    pub fn recording_changed(&mut self) -> bool {
        let now = crate::hda::RECORDING.load(core::sync::atomic::Ordering::Acquire);
        core::mem::replace(&mut self.recording, now) != now
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    /// Reads the clock again if `second` (uptime) is a new one or the settings changed. True if the text changed.
    pub fn update(&mut self, second: u64) -> bool {
        let changes = crate::settings::generation();
        if core::mem::replace(&mut self.second, second) == second
            && core::mem::replace(&mut self.changes, changes) == changes
        {
            return false;
        }
        self.changes = changes;
        let (time, date) = clock_text();
        let changed = time != self.time || date != self.date;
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

    pub fn draw(&self, canvas: &mut Canvas, bar: Rect, hover: bool, clock_hover: bool, pressed: bool) {
        let button = Self::layout_button(bar);
        let theme = super::theme::palette();
        let color = if pressed && hover {
            theme.face_on
        } else if hover {
            theme.face_hover
        } else {
            theme.face
        };
        if self.recording {
            canvas.button(button, "REC", 0xE02020); // the microphone is on: always visible, whatever else is open
        } else {
            canvas.button(button, layout_code(), color);
        }
        let clock = Self::clock_button(bar);
        if clock_hover {
            canvas.fill(clock, if pressed { theme.face_on } else { theme.tint });
        }
        // both texts end at the right edge of their slot: a shorter one leaves the gap on its left
        let y = bar.y + (bar.h - 16) / 2 + 1;
        let (date_end, time_end) = (button.x + LAYOUT_W + GAP + DATE_W, button.x + WIDTH - GAP - GAP);
        let (date_cols, time_cols) = (crate::text::columns(&self.date) as i32, crate::text::columns(&self.time) as i32);
        canvas.label(date_end - date_cols * 8, y, &self.date, date_cols, BLACK);
        canvas.label(time_end - time_cols * 8, y, &self.time, time_cols, BLACK);
    }

    /// The clock (date and time); a click opens Date & Time in the Settings app.
    pub fn clock_button(bar: Rect) -> Rect {
        let x = Self::layout_button(bar).x + LAYOUT_W + GAP / 2;
        Rect::new(x, bar.y + 2, DATE_W + GAP + TIME_W + GAP, bar.h - 4)
    }
}
