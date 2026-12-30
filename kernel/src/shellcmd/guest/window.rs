//! The window of a guest's screen on the desktop (`guest -g`): it shows the guest's frame buffer and hands every key
//! and the raw mouse to its PS/2 devices. Closing it, or Ctrl+] in it, stops the guest.

use crate::gui::{self, native, native_place};
use crate::vm::guest::{Frame, Report, Screen};
use alloc::collections::VecDeque;
use alloc::string::String;

pub const DEFAULT: Screen = Screen { width: 1024, height: 768 };

/// `WxH` of `-g`.
pub fn size(text: &str) -> Option<Screen> {
    let (width, height) = text.split_once('x')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    ((320..=1920).contains(&width) && (200..=1200).contains(&height)).then_some(Screen { width, height })
}

pub struct Window {
    id: u32,
    reports: VecDeque<Report>,
    buttons: u8,
    control: bool,
    /// The size of the picture as the guest had it last: the window follows a change, not the user's resizing.
    size: (usize, usize),
    pub closed: bool,
}

impl Window {
    pub fn open(screen: Screen) -> Result<Window, &'static str> {
        if !gui::active() {
            return Err("-g needs the desktop (type gui)");
        }
        let (width, height) = (screen.width.into(), screen.height.into());
        let id = native::create(0, String::from("Guest"), width, height, 0, Some(0));
        native::with(id, |w| {
            w.raw_keys = true;
            w.raw_mouse = true;
            w.clip = true;
        })
        .ok_or("not enough memory for the window")?;
        let size = (screen.width.into(), screen.height.into());
        Ok(Window { id, reports: VecDeque::new(), buttons: 0, control: false, size, closed: false })
    }

    /// Turns the window's events into what the guest's devices take.
    pub fn read(&mut self) {
        let Some(events) = native::take_events(self.id) else {
            self.closed = true;
            return;
        };
        for event in events {
            let report = match event.message {
                native::WM_CLOSE => {
                    self.closed = true;
                    return;
                }
                native::WM_RAW_KEY => {
                    let (code, pressed) = (event.wparam as u16, event.lparam != 0);
                    if code & 0xFF == 0x1D {
                        self.control = pressed;
                    }
                    // Ctrl+] as on the serial console
                    if code == 0x1B && pressed && self.control {
                        self.closed = true;
                        return;
                    }
                    Report::Key { code, pressed }
                }
                gui::native_mouse::WM_INPUT => {
                    let (dx, dy, changes, wheel) = gui::native_mouse::unpack(event.lparam);
                    // RI_MOUSE_*: two bits (down, up) per button
                    for button in 0..3 {
                        match changes >> (button * 2) & 3 {
                            1 => self.buttons |= 1 << button,
                            2 => self.buttons &= !(1 << button),
                            _ => {}
                        }
                    }
                    Report::Mouse { dx: dx.into(), dy: dy.into(), buttons: self.buttons, wheel: i32::from(wheel) / 120 }
                }
                _ => continue,
            };
            if self.reports.len() < 512 {
                self.reports.push_back(report);
            }
        }
    }

    /// Drops the input that waits for the guest.
    pub fn forget(&mut self) {
        self.reports.clear();
    }

    pub fn report(&mut self) -> Option<Report> {
        self.reports.pop_front()
    }

    /// Shows the guest's picture, if it is another than the one shown.
    pub fn show(&mut self, bytes: &[u8], frame: Frame) {
        let size = (frame.width, frame.height);
        if size != self.size && native_place::resize(self.id, frame.width as i32, frame.height as i32) {
            self.size = size;
            // the desktop takes the frame's new size from the window's place
            native::with(self.id, |w| w.place.moved = true);
        }
        let pixel = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], 0]);
        let lines = || bytes.chunks_exact(frame.stride).map(|line| line[..frame.width * 4].chunks_exact(4));
        // a window the user made smaller shows the top left part, a larger one keeps its border
        let same = |w: &native::Native| {
            let rows = w.pixels.chunks_exact(w.width.max(1) as usize);
            rows.zip(lines()).all(|(row, line)| row.iter().zip(line).all(|(&p, b)| p == pixel(b)))
        };
        if native::peek(self.id, same) == Some(false) {
            native::with(self.id, |w| {
                let rows = w.pixels.chunks_exact_mut(w.width.max(1) as usize);
                for (row, line) in rows.zip(lines()) {
                    row.iter_mut().zip(line).for_each(|(p, b)| *p = pixel(b));
                }
            });
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        native::close(self.id);
    }
}
