//! Surfaces and their pictures. A commit only notes the buffer; the picture is copied once a round of the desktop, so
//! a client that commits without pause costs one copy. A surface with the role of an `xdg_toplevel` is a window.

use super::conn::{Conn, Object};
use super::globals::unknown;
use super::shm::{Buffer, MAX_SIDE};
use super::wire::{self, Args, Event, Fault};
use super::*;
use crate::gui::native;

/// Frame callbacks one surface may have waiting.
const FRAMES: usize = 16;
/// WS_OVERLAPPEDWINDOW: the desktop lets the user resize and maximise such a window.
const STYLE: u32 = 0x00CF_0000;

#[derive(Default)]
pub struct Surface {
    /// `attach` since the last commit: a buffer, or none.
    attached: Option<Option<u32>>,
    asked: Vec<u32>,
    /// Frame callbacks of committed content.
    pub frames: Vec<u32>,
    /// The committed picture that is not copied yet, and the id of its buffer.
    image: Option<(u32, Buffer)>,
    pub cursor: bool,
    pub xdg: Option<u32>,
    pub toplevel: Option<u32>,
    /// `set_window_geometry`: the part of the buffer that is the window.
    pub geometry: Option<[i32; 4]>,
    pub title: String,
    pub window: Option<u32>,
    pub configured: bool,
    pub sent: u32,
    pub acked: u32,
    /// The size the user gave the window; (0, 0): the client decides.
    pub wanted: (i32, i32),
    pub maximised: bool,
}

impl Surface {
    /// Where the window's content starts in the buffer.
    pub fn origin(&self) -> (i32, i32) {
        self.geometry.map_or((0, 0), |g| (g[0], g[1]))
    }

    pub fn close_window(&mut self) {
        if let Some(window) = self.window.take() {
            native::close(window);
            native::touch();
        }
    }
}

impl Conn {
    pub(super) fn surface_request(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                if let Some(surface) = self.surface(id) {
                    surface.close_window();
                }
                self.forget_surface(id);
                self.remove(id);
                Ok(())
            }
            1 => {
                let buffer = args.uint()?;
                if buffer != 0 && !matches!(self.objects.get(&buffer), Some(Object::Buffer(_))) {
                    return Err(wire::fault(id, wire::INVALID_OBJECT, "not a buffer"));
                }
                if let Some(s) = self.surface(id) {
                    s.attached = Some((buffer != 0).then_some(buffer));
                }
                Ok(())
            }
            3 => {
                let callback = args.uint()?;
                self.add(callback, Object::Callback)?;
                let Some(s) = self.surface(id) else { return Err(unknown(id)) };
                if s.asked.len() + s.frames.len() >= FRAMES {
                    return Err(wire::fault(id, wire::NO_MEMORY, "too many frame callbacks"));
                }
                s.asked.push(callback);
                Ok(())
            }
            6 => {
                self.commit(id);
                Ok(())
            }
            // damage, regions, transform, scale, offset: the whole buffer is copied as it is
            2 | 4 | 5 | 7..=10 => Ok(()),
            _ => Err(unknown(id)),
        }
    }

    fn commit(&mut self, id: u32) {
        let Some(surface) = self.surface(id) else { return };
        let attached = surface.attached.take();
        let asked = core::mem::take(&mut surface.asked);
        surface.frames.extend(asked);
        let mut unused = None;
        match attached {
            Some(Some(buffer)) => {
                let picture = match self.objects.get(&buffer) {
                    Some(Object::Buffer(b)) => b.clone(),
                    _ => return, // destroyed between attach and commit
                };
                if let Some(surface) = self.surface(id) {
                    unused = surface.image.replace((buffer, picture)).map(|old| old.0).filter(|&old| old != buffer);
                }
            }
            Some(None) => {
                if let Some(surface) = self.surface(id) {
                    unused = surface.image.take().map(|old| old.0);
                    surface.close_window();
                    surface.configured = false;
                }
            }
            None => {}
        }
        if let Some(buffer) = unused {
            self.release(buffer);
        }
        // the first commit of a window, without a picture, asks for its size
        let first = self.surface(id).is_some_and(|s| s.toplevel.is_some() && !s.configured);
        if first {
            self.configure(id);
        }
    }

    fn release(&mut self, buffer: u32) {
        if matches!(self.objects.get(&buffer), Some(Object::Buffer(_))) {
            self.send(Event::new(buffer, 0));
        }
    }

    /// Copies the committed pictures into their windows and gives the buffers back.
    pub fn present(&mut self, owner: u32) {
        for id in self.ids(|o| matches!(o, Object::Surface(s) if s.image.is_some())) {
            let Some(surface) = self.surface(id) else { continue };
            let Some((buffer, picture)) = surface.image.take() else { continue };
            if surface.toplevel.is_some() && surface.configured && !surface.cursor {
                show(owner, surface, &picture);
            }
            self.release(buffer);
        }
    }

    /// Answers the frame callbacks: the client may draw the next picture.
    pub fn frames_done(&mut self, time: u32) {
        for id in self.ids(|o| matches!(o, Object::Surface(s) if !s.frames.is_empty())) {
            let frames = self.surface(id).map_or_else(Vec::new, |s| core::mem::take(&mut s.frames));
            for callback in frames {
                if matches!(self.objects.get(&callback), Some(Object::Callback)) {
                    self.send(Event::new(callback, 0).uint(time));
                    self.remove(callback);
                }
            }
        }
    }
}

/// The part of the buffer that is shown: the window geometry, cut to the buffer.
fn visible(surface: &Surface, picture: &Buffer) -> (i32, i32, i32, i32) {
    let [x, y, w, h] = surface.geometry.unwrap_or([0, 0, picture.width, picture.height]);
    let (x, y) = (x.clamp(0, picture.width - 1), y.clamp(0, picture.height - 1));
    (x, y, w.clamp(1, picture.width - x), h.clamp(1, picture.height - y))
}

fn show(owner: u32, surface: &mut Surface, picture: &Buffer) {
    let (x, y, width, height) = visible(surface, picture);
    let window = match surface.window {
        Some(window) => window,
        None => {
            let window = native::create(owner, surface.title.clone(), width, height, 0, Some(0));
            if window == 0 {
                crate::gui::report("wayland: no room for a window");
                return;
            }
            native::with(window, |w| (w.raw_keys, w.place.style) = (true, STYLE));
            surface.window = Some(window);
            window
        }
    };
    let Some(old) = native::peek(window, |w| (w.width, w.height)) else { return };
    // while the client has not answered the user's new size, its old pictures do not change the window
    let follows = !surface.maximised && surface.acked == surface.sent;
    let size = if follows { (width.clamp(16, MAX_SIDE), height.clamp(16, MAX_SIDE)) } else { old };
    let area = (size.0 * size.1) as usize;
    let Some(mut pixels) = native::replacement(owner, (old.0 * old.1) as usize, area, 0) else { return };
    let shared = width.min(size.0) as usize;
    for row in 0..height.min(size.1) {
        let at = (row * size.0) as usize;
        picture.row(x, y + row, &mut pixels[at..at + shared]);
    }
    if follows {
        surface.wanted = (0, 0);
    }
    native::with(window, |w| {
        (w.pixels, w.width, w.height) = (pixels, size.0, size.1);
        w.place.moved |= size != old;
    });
}

/// The client's title, on the window if it is there.
pub fn retitle(surface: &Surface) {
    if let Some(window) = surface.window {
        native::with(window, |w| w.title = surface.title.clone());
    }
}

pub fn minimise(surface: &Surface) {
    if let Some(window) = surface.window {
        native::with(window, |w| w.place.request = Some(true));
    }
}
