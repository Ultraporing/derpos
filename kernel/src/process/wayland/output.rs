//! Where pictures go, once a round: the pixels of a surface's buffer into its window, or, for surfaces with
//! subsurfaces, popups, cursors and drag icons, into copies that are composed.

use super::compose::Image;
use super::conn::{Conn, Object};
use super::shm::{Buffer, MAX_SIDE};
use super::surface::{Role, Surface};
use super::wire::Event;
use super::*;
use crate::gui::native;

/// WS_OVERLAPPEDWINDOW: the desktop lets the user resize and maximise such a window.
const STYLE: u32 = 0x00CF_0000;

impl Conn {
    /// A surface that gets subsurfaces keeps a copy of its picture from now on: what its window shows is it.
    pub fn keep_picture(&mut self, id: u32) {
        let account = self.pixels.clone();
        let Some(s) = self.surface(id) else { return };
        let (None, Some(window), Some((width, height))) = (&s.content, s.window, s.size) else { return };
        let Some(mut image) = Image::clear(&account, width, height) else { return };
        let (left, top) = s.origin();
        native::pixels(window, |y, row| {
            let Some(line) = y.checked_add(top).filter(|&y| y >= 0 && y < height) else { return };
            for (x, &pixel) in row.iter().enumerate() {
                let x = x as i32 + left;
                if x >= 0 && x < width {
                    image.pixels[(line * width + x) as usize] = pixel | 0xFF00_0000;
                }
            }
        });
        s.content = Some(image);
    }

    /// A surface alone is copied straight into its window.
    fn alone(&mut self, id: u32) -> bool {
        self.surface(id).is_some_and(|s| matches!(s.role, Role::Toplevel(_)) && s.stack.len() < 2)
    }

    /// Takes the applied pictures, composes what changed and gives the buffers back.
    pub fn present(&mut self, owner: u32) {
        let account = self.pixels.clone();
        for id in self.ids(|o| matches!(o, Object::Surface(s) if s.image.is_some())) {
            let alone = self.alone(id);
            let Some(surface) = self.surface(id) else { continue };
            let Some((buffer, picture)) = surface.image.take() else { continue };
            match surface.role {
                Role::Toplevel(_) if alone => {
                    if surface.configured {
                        show(owner, surface, Picture::Buffer(&picture));
                    }
                    (surface.content, surface.dirty) = (None, false);
                }
                _ => {
                    surface.content = None; // first, so that the old copy's pixels are free
                    surface.content = Image::copy(&account, &picture);
                }
            }
            self.release(buffer);
        }
        for id in self.ids(|o| matches!(o, Object::Surface(s) if s.dirty && !matches!(s.role, Role::Sub { .. }))) {
            if let Some(surface) = self.surface(id) {
                surface.dirty = false;
            }
            self.compose_root(owner, id);
        }
    }

    fn compose_root(&mut self, owner: u32, id: u32) {
        let alone = self.alone(id);
        let account = self.pixels.clone();
        let Some(surface) = self.surface(id) else { return };
        match surface.role {
            // alone again: its window keeps what it shows until the next picture
            Role::Toplevel(_) if !alone && surface.configured && surface.size.is_some() => {
                let [left, top, width, height] = window_part(surface);
                let Some(mut image) = Image::clear(&account, width, height) else { return };
                image.pixels.fill(0xFF00_0000);
                self.draw_tree(&mut image, id, -left, -top, 0);
                if let Some(surface) = self.surface(id) {
                    show(owner, surface, Picture::Composed(&image));
                }
            }
            Role::Popup(_) => self.compose_popup(id),
            Role::Cursor | Role::Icon => native::touch(),
            _ => {}
        }
    }

    /// The surface and its subsurfaces, bottom to top, with the surface's corner at (x, y) of `into`.
    pub fn draw_tree(&self, into: &mut Image, id: u32, x: i32, y: i32, depth: usize) {
        let Some(Object::Surface(surface)) = self.objects.get(&id) else { return };
        if surface.size.is_none() {
            return;
        }
        let own = [id];
        let stack = if surface.stack.is_empty() { &own[..] } else { &surface.stack };
        for &part in stack {
            if part == id {
                if let Some(content) = &surface.content {
                    into.blend(content, x, y);
                }
            } else if depth < super::subsurface::DEPTH
                && let Some(Object::Surface(child)) = self.objects.get(&part)
            {
                let (cx, cy) = (x.saturating_add(child.position.0), y.saturating_add(child.position.1));
                self.draw_tree(into, part, cx, cy, depth + 1);
            }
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

enum Picture<'a> {
    Buffer(&'a Buffer),
    Composed(&'a Image),
}

/// [x, y, width, height] of the surface that is the window: its geometry, cut to the surface.
fn window_part(surface: &Surface) -> [i32; 4] {
    let (width, height) = surface.size.unwrap_or((1, 1));
    let [x, y, w, h] = surface.geometry.unwrap_or([0, 0, width, height]);
    let (x, y) = (x.clamp(0, width - 1), y.clamp(0, height - 1));
    [x, y, w.clamp(1, width - x), h.clamp(1, height - y)]
}

fn show(owner: u32, surface: &mut Surface, picture: Picture) {
    let (x, y, width, height) = match picture {
        Picture::Buffer(_) => window_part(surface).into(),
        Picture::Composed(image) => (0, 0, image.width, image.height),
    };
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
        let out = &mut pixels[at..at + shared];
        match picture {
            Picture::Buffer(buffer) => buffer.row(x, y + row, out),
            Picture::Composed(image) => {
                out.copy_from_slice(&image.pixels[(row * image.width) as usize..][..shared]);
            }
        }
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
