//! Where the graphics screen of a DOS program is shown: a window of the desktop (keys and closing come from the
//! window), or the screen of the text console (scaled, centred).

use crate::console;
use crate::gui::{self, native, native_keys};
use crate::vm::dos::GuestKey;
use alloc::string::String;

#[derive(Default)]
pub struct Gfx {
    window: Option<u32>,
    /// On the text console: the screen is ours until the program leaves graphics.
    console: bool,
    ctrl: bool,
    mouse: (i32, i32),
    buttons: u8,
    shown: u8,
    /// Ctrl+C or a closed window.
    pub stopped: bool,
}

/// The largest picture there is room for: a window of the desktop may be larger than the screen, the text console shows
/// it on the frame buffer itself.
pub fn limit() -> (usize, usize) {
    if gui::active() {
        return (4096, 4096);
    }
    console::framebuffer().map_or((0, 0), |(_, width, height, _, _)| (width, height))
}

impl Gfx {
    pub fn start(&mut self, title: &str, width: usize, height: usize) -> Result<(), &'static str> {
        if gui::active() {
            let id = native::create(0, String::from(title), width as i32, height as i32, 0, Some(0));
            // movement as the raw mouse of a game, and the pointer stays in the window once it was clicked
            native::with(id, |w| {
                w.raw_mouse = true;
                w.clip = true;
            });
            self.window = Some(id);
            return Ok(());
        }
        let Some((fb, screen_width, screen_height, stride, _)) = console::framebuffer() else {
            return Err("there is no frame buffer for a graphics mode");
        };
        if width > screen_width || height > screen_height {
            return Err("the screen is too small for this graphics mode");
        }
        for row in 0..screen_height {
            unsafe { core::slice::from_raw_parts_mut(fb.add(row * stride), stride).fill(0) };
        }
        crate::display::damage_all();
        self.console = true;
        Ok(())
    }

    pub fn end(&mut self) {
        if let Some(id) = self.window.take() {
            native::close(id);
        }
        if core::mem::take(&mut self.console) {
            console::repaint();
        }
    }

    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    pub fn show(&mut self, width: usize, height: usize, rgb: &[u32]) {
        if let Some(id) = self.window {
            if native::with(id, |w| {
                if w.pixels.len() == rgb.len() {
                    w.pixels.copy_from_slice(rgb);
                }
            })
            .is_none()
            {
                self.stopped = true; // the window was closed
            }
            return;
        }
        let Some((fb, screen_width, screen_height, stride, bgr)) = console::framebuffer() else { return };
        let scale = (screen_width / width).min(screen_height / height).max(1);
        let (x0, y0) =
            (screen_width.saturating_sub(width * scale) / 2, screen_height.saturating_sub(height * scale) / 2);
        let mut line = alloc::vec![0u32; width * scale];
        for (y, row) in rgb.chunks(width).enumerate() {
            for (x, &c) in row.iter().enumerate() {
                let c = if bgr { c } else { (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF) };
                line[x * scale..(x + 1) * scale].fill(c);
            }
            for k in 0..scale {
                let row = y0 + y * scale + k;
                if row < screen_height && x0 + line.len() <= stride {
                    unsafe { core::ptr::copy_nonoverlapping(line.as_ptr(), fb.add(row * stride + x0), line.len()) };
                }
            }
        }
        crate::display::damage(y0, y0 + height * scale);
    }

    /// Movement and buttons since the last look, if anything happened.
    pub fn take_mouse(&mut self) -> Option<(i32, i32, u8)> {
        let moved = core::mem::take(&mut self.mouse);
        (moved != (0, 0) || self.buttons != self.shown).then(|| {
            self.shown = self.buttons;
            (moved.0, moved.1, self.buttons)
        })
    }

    /// The next key of the window (None if there is none; a closed window stops the program).
    pub fn poll(&mut self) -> Option<GuestKey> {
        let id = self.window?;
        loop {
            let got = native::with(id, |w| {
                let event = w.events.pop_front()?;
                let ascii = match w.events.front() {
                    Some(next) if next.message == native::WM_CHAR && event.message == native::WM_KEYDOWN => {
                        // cursor keys and the like are private use characters: no character for DOS
                        let c = u8::try_from(next.wparam).unwrap_or(0);
                        w.events.pop_front();
                        c
                    }
                    _ => 0,
                };
                Some((event.message, event.wparam as u32, ascii, event.lparam))
            });
            let Some(got) = got else {
                self.stopped = true;
                return None;
            };
            let (message, vk, ascii, packed) = got?;
            if message == gui::native_mouse::WM_INPUT {
                let (dx, dy, changes, _) = gui::native_mouse::unpack(packed);
                self.mouse.0 += dx as i32;
                self.mouse.1 += dy as i32;
                // RI_MOUSE_*: two bits (down, up) per button
                for button in 0..3 {
                    match changes >> (button * 2) & 3 {
                        1 => self.buttons |= 1 << button,
                        2 => self.buttons &= !(1 << button),
                        _ => {}
                    }
                }
                continue;
            }
            let pressed = match message {
                native::WM_KEYDOWN => true,
                native::WM_KEYUP => false,
                _ => continue,
            };
            if vk == 0x11 {
                self.ctrl = pressed;
            }
            if pressed && self.ctrl && vk == 0x43 {
                self.stopped = true; // Ctrl+C
                return None;
            }
            if let Some((scan, mut extended)) = scan_of_vk(vk) {
                // the right Ctrl and Alt (AltGr) carry the extended bit of lParam
                extended |= matches!(vk, 0x11 | 0x12) && packed as u64 & native_keys::EXTENDED != 0;
                return Some(GuestKey { ascii, scan, extended, pressed });
            }
        }
    }
}

/// Scan code (set 1) of a Windows virtual key code.
fn scan_of_vk(vk: u32) -> Option<(u8, bool)> {
    Some(match vk {
        0x0D => (0x1C, false),
        0x08 => (0x0E, false),
        0x09 => (0x0F, false),
        0x1B => (0x01, false),
        0x20 => (0x39, false),
        0x10 => (0x2A, false),
        0x11 => (0x1D, false),
        0x12 => (0x38, false),
        0x26 => (0x48, true),
        0x28 => (0x50, true),
        0x25 => (0x4B, true),
        0x27 => (0x4D, true),
        0x24 => (0x47, true),
        0x23 => (0x4F, true),
        0x2E => (0x53, true),
        0x2D => (0x52, true),
        0x21 => (0x49, true),
        0x22 => (0x51, true),
        0x70..=0x79 => (0x3B + (vk - 0x70) as u8, false),
        0x7A | 0x7B => (0x57 + (vk - 0x7A) as u8, false),
        0xBC => (0x33, false),
        0xBE => (0x34, false),
        0xBD => (0x0C, false),
        0xBB => (0x0D, false),
        0x30..=0x39 | 0x41..=0x5A => match super::doskeys::scan_for_ascii(vk as u8) {
            0 => return None,
            s => (s, false),
        },
        _ => return None,
    })
}
