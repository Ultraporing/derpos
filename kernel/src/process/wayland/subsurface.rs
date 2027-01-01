//! `wl_subcompositor`: surfaces that are parts of another one, placed in it and stacked with it. The tree is bounded
//! in depth and in the parts of one surface, and cannot loop.

use super::conn::{Conn, Object};
use super::globals::unknown;
use super::popup::FAR;
use super::surface::Role;
use super::wire::{self, Args, Fault};
use super::*;

/// How deep subsurfaces nest, and how many one surface has.
pub const DEPTH: usize = 8;
const PARTS: usize = 64;
const BAD_SURFACE: u32 = 0;

impl Conn {
    pub(super) fn subcompositor(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => self.remove(id),
            1 => {
                let (new, surface, parent) = (args.uint()?, args.uint()?, args.uint()?);
                let bad = || wire::fault(id, BAD_SURFACE, "not a surface for this");
                if self.surface(surface).is_none() || self.surface(parent).is_none() {
                    return Err(bad());
                }
                // neither itself nor below itself, and not too deep with what already hangs on it
                let (mut at, mut above) = (parent, 1);
                loop {
                    if at == surface || above > DEPTH {
                        return Err(bad());
                    }
                    match self.surface(at).map(|s| s.role) {
                        Some(Role::Sub { parent, .. }) => (at, above) = (parent, above + 1),
                        _ => break,
                    }
                }
                if above + self.height(surface, 0) > DEPTH {
                    return Err(bad());
                }
                if self.surface(parent).is_some_and(|p| p.stack.len() > PARTS) {
                    return Err(wire::fault(id, wire::NO_MEMORY, "too many subsurfaces"));
                }
                // once only: a surface in two stacks, or twice in one, would be drawn over and over
                if self.surface(surface).is_some_and(|s| s.xdg.is_some() || s.role != Role::None) {
                    return Err(bad());
                }
                self.give_role(surface, Role::Sub { object: new, parent }, id)?;
                self.add(new, Object::Subsurface(surface))?;
                self.keep_picture(parent);
                if let Some(p) = self.surface(parent) {
                    let mut stack = p.stack_pending.take().unwrap_or_else(|| p.stack.clone());
                    if stack.is_empty() {
                        stack.push(parent);
                    }
                    stack.push(surface);
                    // the new part is on top at once; it is only shown with its own first picture
                    (p.stack, p.stack_pending) = (stack, None);
                }
                if let Some(s) = self.surface(surface) {
                    (s.sync, s.position, s.position_pending) = (true, (0, 0), None);
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn subsurface(&mut self, id: u32, surface: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        let parent = match self.surface(surface).map(|s| s.role) {
            Some(Role::Sub { object, parent }) if object == id => Some(parent),
            _ => None, // the surface or its parent is gone
        };
        match opcode {
            0 => {
                if parent.is_some() {
                    self.leave_parent(surface);
                    if let Some(s) = self.surface(surface) {
                        s.role = Role::None;
                    }
                    self.forget_surface(surface);
                }
                self.remove(id);
            }
            1 => {
                let position = (args.int()?.clamp(-FAR, FAR), args.int()?.clamp(-FAR, FAR));
                if let Some(s) = self.surface(surface) {
                    s.position_pending = Some(position);
                }
            }
            2 | 3 => {
                let sibling = args.uint()?;
                let Some(parent) = parent else { return Ok(()) };
                let Some(p) = self.surface(parent) else { return Ok(()) };
                let mut stack = p.stack_pending.take().unwrap_or_else(|| p.stack.clone());
                stack.retain(|&other| other != surface);
                let Some(at) = stack.iter().position(|&other| other == sibling) else {
                    return Err(wire::fault(id, BAD_SURFACE, "not a sibling or the parent"));
                };
                stack.insert(at + usize::from(opcode == 2), surface);
                p.stack_pending = Some(stack);
            }
            4 => {
                if let Some(s) = self.surface(surface) {
                    s.sync = true;
                }
            }
            5 => {
                if let Some(s) = self.surface(surface) {
                    s.sync = false;
                }
                if !self.synchronized(surface) {
                    self.apply(surface, 0);
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    /// How many levels of subsurfaces hang on a surface.
    fn height(&mut self, id: u32, depth: usize) -> usize {
        let parts = self.surface(id).map_or_else(Vec::new, |s| s.stack.clone());
        let below = parts.into_iter().filter(|&part| part != id && depth < DEPTH);
        below.map(|part| 1 + self.height(part, depth + 1)).max().unwrap_or(0)
    }

    /// After a surface's state was applied: its subsurfaces' places, and what synchronized ones committed.
    pub fn apply_children(&mut self, id: u32, depth: usize) {
        let Some(surface) = self.surface(id) else { return };
        if depth >= DEPTH || surface.stack.len() < 2 {
            return;
        }
        for child in surface.stack.clone() {
            if child == id {
                continue;
            }
            let Some(s) = self.surface(child) else { continue };
            if let Some(position) = s.position_pending.take() {
                (s.position, s.dirty) = (position, true);
                self.mark(child);
            }
            if self.synchronized(child) {
                self.apply(child, depth + 1);
            }
        }
    }

    /// The root of the tree a surface belongs to, and where it lies in it.
    pub fn root_of(&self, mut id: u32) -> (u32, i32, i32) {
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..=DEPTH {
            let Some(Object::Surface(s)) = self.objects.get(&id) else { break };
            let Role::Sub { parent, .. } = s.role else { break };
            (x, y) = (x.saturating_add(s.position.0), y.saturating_add(s.position.1));
            id = parent;
        }
        (id, x, y)
    }

    /// The tree of a surface has to be composed again.
    pub fn mark(&mut self, id: u32) {
        let (root, ..) = self.root_of(id);
        let changed = self.surface(id).is_some_and(|s| s.dirty);
        if changed && let Some(root) = self.surface(root) {
            root.dirty = true;
        }
    }

    fn leave_parent(&mut self, id: u32) {
        let Some(Role::Sub { parent, .. }) = self.surface(id).map(|s| s.role) else { return };
        self.mark_root_dirty(parent);
        if let Some(p) = self.surface(parent) {
            p.stack.retain(|&other| other != id);
            if let Some(stack) = &mut p.stack_pending {
                stack.retain(|&other| other != id);
            }
        }
    }

    fn mark_root_dirty(&mut self, id: u32) {
        let (root, ..) = self.root_of(id);
        if let Some(root) = self.surface(root) {
            root.dirty = true;
        }
    }

    /// A surface goes: it leaves its parent, and its own subsurfaces are shown no longer.
    pub fn orphan(&mut self, id: u32) {
        self.leave_parent(id);
        let parts = self.surface(id).map_or_else(Vec::new, |s| core::mem::take(&mut s.stack));
        for part in parts {
            if part != id
                && let Some(s) = self.surface(part)
            {
                s.role = Role::None;
                self.forget_surface(part);
            }
        }
    }
}
