//! `wl_surface` and its state. What a client asks for is pending until its `commit`; a synchronized subsurface keeps
//! committed state until its parent's is applied. A commit only notes the buffer: the picture is copied once a round
//! of the desktop (output.rs), so a client that commits without pause costs one copy.

use super::compose::Image;
use super::conn::{Conn, Object};
use super::globals::unknown;
use super::region::Region;
use super::shm::Buffer;
use super::wire::{self, Args, Fault};
use super::*;

/// Frame callbacks one surface may have waiting.
const FRAMES: usize = 16;
const ROLE: u32 = 0;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Role {
    #[default]
    None,
    /// `xdg_toplevel`, with its object.
    Toplevel(u32),
    /// `xdg_popup`, with its object.
    Popup(u32),
    /// `wl_subsurface`: its object and the parent surface.
    Sub {
        object: u32,
        parent: u32,
    },
    Cursor,
    /// The picture that follows the pointer while something is dragged.
    Icon,
}

/// State a commit hands over.
#[derive(Default)]
pub struct State {
    /// A buffer and its picture, or none.
    pub attach: Option<Option<(u32, Buffer)>>,
    pub frames: Vec<u32>,
    pub input: Option<Option<Region>>,
    /// How far the new buffer's top left corner moved.
    pub offset: (i32, i32),
}

#[derive(Default)]
pub struct Surface {
    pub role: Role,
    /// The `xdg_surface` object.
    pub xdg: Option<u32>,
    pending: State,
    /// Committed by a synchronized subsurface, not applied yet.
    cached: State,
    attached_buffer: Option<u32>,
    /// Applied frame callbacks, answered with the next picture.
    pub frames: Vec<u32>,
    /// The applied picture that is not copied yet, and the id of its buffer.
    pub image: Option<(u32, Buffer)>,
    /// The copy of it, kept where it is composed with others or shown by the desktop itself.
    pub content: Option<Image>,
    /// The size of the applied picture; `None`: there is none, the surface is not mapped.
    pub size: Option<(i32, i32)>,
    /// A picture of this surface or of one of its subsurfaces changed.
    pub dirty: bool,
    pub input: Option<Region>,
    /// This surface and its subsurfaces from bottom to top, once it has any.
    pub stack: Vec<u32>,
    pub stack_pending: Option<Vec<u32>>,
    /// A subsurface's place in its parent.
    pub position: (i32, i32),
    pub position_pending: Option<(i32, i32)>,
    pub sync: bool,
    /// `set_window_geometry`: the part of the surface that is the window.
    pub geometry: Option<[i32; 4]>,
    pub title: String,
    pub window: Option<u32>,
    pub configured: bool,
    pub sent: u32,
    pub acked: u32,
    /// The size the user gave the window; (0, 0): the client decides.
    pub wanted: (i32, i32),
    pub maximised: bool,
    pub popup: Option<alloc::boxed::Box<super::popup::Popup>>,
}

impl Surface {
    /// Where the window's content starts in the surface.
    pub fn origin(&self) -> (i32, i32) {
        self.geometry.map_or((0, 0), |g| (g[0], g[1]))
    }

    /// Is the point, in surface coordinates, where the surface takes input?
    pub fn takes(&self, x: i32, y: i32) -> bool {
        self.size.is_some_and(|(w, h)| x >= 0 && y >= 0 && x < w && y < h)
            && self.input.as_ref().is_none_or(|r| r.contains(x, y))
    }

    pub fn close_window(&mut self) {
        if let Some(window) = self.window.take() {
            crate::gui::native::close(window);
            crate::gui::native::touch();
        }
    }
}

impl Conn {
    pub(super) fn surface_request(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                self.destroy_surface(id)?;
                self.remove(id);
            }
            1 => {
                let buffer = args.uint()?;
                let offset = (args.int()?, args.int()?);
                let picture = match self.objects.get(&buffer) {
                    Some(Object::Buffer(picture)) => Some((buffer, picture.clone())),
                    _ if buffer == 0 => None,
                    _ => return Err(wire::fault(id, wire::INVALID_OBJECT, "not a buffer")),
                };
                if let Some(s) = self.surface(id) {
                    (s.pending.attach, s.pending.offset) = (Some(picture), offset);
                }
            }
            3 => {
                let callback = args.uint()?;
                self.add(callback, Object::Callback)?;
                let Some(s) = self.surface(id) else { return Err(unknown(id)) };
                if s.pending.frames.len() + s.cached.frames.len() + s.frames.len() >= FRAMES {
                    return Err(wire::fault(id, wire::NO_MEMORY, "too many frame callbacks"));
                }
                s.pending.frames.push(callback);
            }
            5 => {
                let region = args.uint()?;
                let region = match self.objects.get(&region) {
                    Some(Object::Region(region)) => Some(region.clone()),
                    _ if region == 0 => None,
                    _ => return Err(wire::fault(id, wire::INVALID_OBJECT, "not a region")),
                };
                if let Some(s) = self.surface(id) {
                    s.pending.input = Some(region);
                }
            }
            6 => self.commit(id),
            // damage, opaque region, transform, scale: the whole buffer is copied as it is
            2 | 4 | 7..=10 => {}
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    /// A role for a surface that has none; the same kind of role may be given again.
    pub fn give_role(&mut self, id: u32, role: Role, error: u32) -> Result<(), Fault> {
        match self.surface(id) {
            Some(s) if s.role == Role::None || core::mem::discriminant(&s.role) == core::mem::discriminant(&role) => {
                s.role = role;
                Ok(())
            }
            _ => Err(wire::fault(error, ROLE, "the surface has a role")),
        }
    }

    /// Is the surface a subsurface whose commits wait for its parent's?
    pub fn synchronized(&self, mut id: u32) -> bool {
        for _ in 0..=super::subsurface::DEPTH {
            let Some(Object::Surface(s)) = self.objects.get(&id) else { break };
            let Role::Sub { parent, .. } = s.role else { break };
            if s.sync {
                return true;
            }
            id = parent;
        }
        false
    }

    fn commit(&mut self, id: u32) {
        let wait = self.synchronized(id);
        let Some(surface) = self.surface(id) else { return };
        let pending = core::mem::take(&mut surface.pending);
        let mut unused = None;
        let cached = &mut surface.cached;
        cached.frames.extend(pending.frames);
        cached.input = pending.input.or(cached.input.take());
        cached.offset =
            (cached.offset.0.saturating_add(pending.offset.0), cached.offset.1.saturating_add(pending.offset.1));
        if let Some(attach) = pending.attach {
            let new = attach.as_ref().map(|a| a.0);
            // a buffer that was committed and never shown is given back
            unused = cached.attach.replace(attach).flatten().map(|a| a.0).filter(|&old| Some(old) != new);
        }
        if let Some(buffer) = unused {
            self.release(buffer);
        }
        if !wait {
            self.apply(id, 0);
        }
    }

    /// Makes the committed state of a surface current, and then that of what waits for it.
    pub fn apply(&mut self, id: u32, depth: usize) {
        let Some(surface) = self.surface(id) else { return };
        let state = core::mem::take(&mut surface.cached);
        surface.frames.extend(state.frames);
        if let Some(input) = state.input {
            surface.input = input;
        }
        if let Some(stack) = surface.stack_pending.take() {
            (surface.stack, surface.dirty) = (stack, true);
        }
        let mut unused = None;
        let mut unmapped = false;
        match state.attach {
            Some(Some((buffer, picture))) => {
                surface.size = Some((picture.width, picture.height));
                unused = surface.image.replace((buffer, picture)).map(|old| old.0).filter(|&old| old != buffer);
                surface.attached_buffer = Some(buffer);
                surface.dirty = true;
            }
            Some(None) => {
                unused = surface.image.take().map(|old| old.0);
                (surface.content, surface.size, surface.attached_buffer) = (None, None, None);
                surface.dirty = true;
                unmapped = true;
            }
            None => {}
        }
        if surface.role == Role::Icon {
            let (x, y) = surface.position;
            surface.position = (x.saturating_add(state.offset.0), y.saturating_add(state.offset.1));
        }
        if surface.role == Role::Cursor && state.offset != (0, 0) {
            self.cursor_moved(id, state.offset);
        }
        if let Some(buffer) = unused {
            self.release(buffer);
        }
        self.mark(id);
        if unmapped {
            self.unmapped(id);
        }
        // the first commit of a window or popup, without a picture, asks for its size
        let role = self.surface(id).map(|s| (s.role, s.configured, s.size));
        match role {
            Some((Role::Toplevel(_), false, _)) => self.configure(id),
            Some((Role::Popup(_), false, _)) => self.configure_popup(id, None),
            _ => {}
        }
        self.apply_children(id, depth);
    }

    fn unmapped(&mut self, id: u32) {
        let Some(surface) = self.surface(id) else { return };
        match surface.role {
            Role::Toplevel(_) => {
                surface.close_window();
                surface.configured = false;
                self.dismiss_children(id);
            }
            Role::Popup(_) => {
                surface.configured = false;
                self.dismiss_children(id);
            }
            _ => {}
        }
    }

    pub fn release(&mut self, buffer: u32) {
        if matches!(self.objects.get(&buffer), Some(Object::Buffer(_))) {
            self.send(wire::Event::new(buffer, 0));
        }
    }

    fn destroy_surface(&mut self, id: u32) -> Result<(), Fault> {
        let Some(surface) = self.surface(id) else { return Ok(()) };
        if matches!(surface.role, Role::Toplevel(_) | Role::Popup(_)) {
            return Err(wire::fault(id, wire::INVALID_OBJECT, "the surface's role object is still there"));
        }
        surface.close_window();
        let callbacks: Vec<u32> = [&mut surface.pending.frames, &mut surface.cached.frames, &mut surface.frames]
            .into_iter()
            .flat_map(core::mem::take)
            .collect();
        let buffer = surface.cached.attach.take().flatten().map(|a| a.0);
        for callback in callbacks {
            self.remove(callback);
        }
        if let Some(buffer) = buffer {
            self.release(buffer);
        }
        self.orphan(id);
        self.forget_surface(id);
        Ok(())
    }
}
