//! `xdg_popup` and `xdg_positioner`: menus, drop down lists and tooltips. A popup lies over its parent's window, may
//! reach beyond it, and is placed by the positioner's rules so that it stays on the screen (flipped, slid or made
//! smaller). A popup with a grab takes the keyboard, and a click elsewhere dismisses it.

use super::compose::Image;
use super::conn::{Conn, Object};
use super::globals::unknown;
use super::surface::Role;
use super::wire::{self, Args, Event, Fault};
use super::*;
use crate::gui::native;

/// Popups one client may have open.
const POPUPS: usize = 32;
const INVALID_POPUP_PARENT: u32 = 3;
const NOT_THE_TOPMOST: u32 = 2;
const INVALID_POSITIONER: u32 = 5;
/// The farthest a positioner's numbers reach: sums of them fit.
pub(super) const FAR: i32 = 1 << 16;

/// Where a popup wants to be, relative to its parent's window.
#[derive(Clone, Copy, Default)]
pub struct Positioner {
    size: (i32, i32),
    anchor_rect: Option<[i32; 4]>,
    anchor: u32,
    gravity: u32,
    adjust: u32,
    offset: (i32, i32),
}

pub struct Popup {
    /// The parent surface.
    pub parent: u32,
    positioner: Positioner,
    /// Where its window geometry lies in the parent's, and how big it is told to be.
    pub place: [i32; 4],
    pub grab: bool,
    /// Done with: it is shown no longer and only waits to be destroyed.
    pub dismissed: bool,
    /// It has a picture and is not dismissed.
    pub shown: bool,
    /// The picture composed with its subsurfaces; a popup without any shows its surface's own.
    pub layer: Option<Image>,
}

/// The sides an anchor or gravity value names: -1 left or top, 1 right or bottom, 0 the middle.
fn sides(value: u32) -> (i32, i32) {
    let x = match value {
        3 | 5 | 6 => -1,
        4 | 7 | 8 => 1,
        _ => 0,
    };
    let y = match value {
        1 | 5 | 7 => -1,
        2 | 6 | 8 => 1,
        _ => 0,
    };
    (x, y)
}

/// One axis of the positioner's rules: `start` and `length` of the anchor rectangle, the sides of anchor and gravity.
fn along(start: i32, length: i32, anchor: i32, gravity: i32, size: i32, offset: i32) -> i32 {
    let at = match anchor {
        -1 => start,
        1 => start + length,
        _ => start + length / 2,
    };
    offset
        + match gravity {
            -1 => at - size,
            1 => at,
            _ => at - size / 2,
        }
}

impl Positioner {
    /// [x, y, width, height] relative to the parent's window, kept inside `bounds` [left, top, right, bottom] (in the
    /// same coordinates) as far as the adjustments asked for allow.
    fn place(&self, bounds: [i32; 4]) -> [i32; 4] {
        let [rx, ry, rw, rh] = self.anchor_rect.unwrap_or_default();
        let (anchor, gravity) = (sides(self.anchor), sides(self.gravity));
        let axis =
            |start, length, anchor: i32, gravity: i32, size: i32, offset: i32, (low, high): (i32, i32), bit: u32| {
                let mut size = size;
                let mut at = along(start, length, anchor, gravity, size, offset);
                let out = |at: i32, size: i32| at < low || at + size > high;
                let (slide, flip, resize) =
                    (self.adjust & bit != 0, self.adjust & bit << 2 != 0, self.adjust & bit << 4 != 0);
                if flip && out(at, size) {
                    let other = along(start, length, -anchor, -gravity, size, -offset);
                    if !out(other, size) {
                        at = other;
                    }
                }
                if slide && out(at, size) {
                    at = at.min(high - size).max(low);
                }
                if resize && out(at, size) {
                    let (from, to) = (at.max(low), (at + size).min(high));
                    if to > from {
                        (at, size) = (from, to - from);
                    }
                }
                (at, size)
            };
        let (x, width) = axis(rx, rw, anchor.0, gravity.0, self.size.0, self.offset.0, (bounds[0], bounds[2]), 1);
        let (y, height) = axis(ry, rh, anchor.1, gravity.1, self.size.1, self.offset.1, (bounds[1], bounds[3]), 2);
        [x, y, width, height]
    }
}

impl Conn {
    pub(super) fn positioner(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        let mut near = || Ok::<_, Fault>(args.int()?.clamp(-FAR, FAR));
        let Some(Object::Positioner(p)) = self.objects.get_mut(&id) else { return Err(unknown(id)) };
        let bad = || wire::fault(id, INVALID_POSITIONER, "bad positioner");
        match opcode {
            0 => self.remove(id),
            1 => {
                let size = (near()?, near()?);
                if size.0 <= 0 || size.1 <= 0 {
                    return Err(bad());
                }
                p.size = size;
            }
            2 => {
                let rect = [near()?, near()?, near()?, near()?];
                if rect[2] < 0 || rect[3] < 0 {
                    return Err(bad());
                }
                p.anchor_rect = Some(rect);
            }
            3 => p.anchor = args.uint()?,
            4 => p.gravity = args.uint()?,
            5 => p.adjust = args.uint()?,
            6 => p.offset = (near()?, near()?),
            // reactive, parent size, parent configure: placed anew when asked to
            7..=9 => {}
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    fn positioner_of(&self, id: u32) -> Result<Positioner, Fault> {
        match self.objects.get(&id) {
            Some(Object::Positioner(p)) if p.size.0 > 0 && p.anchor_rect.is_some() => Ok(*p),
            _ => Err(wire::fault(id, INVALID_POSITIONER, "incomplete positioner")),
        }
    }

    /// `xdg_surface.get_popup`.
    pub(super) fn new_popup(&mut self, xdg: u32, surface: u32, args: &mut Args) -> Result<(), Fault> {
        let (new, parent, positioner) = (args.uint()?, args.uint()?, args.uint()?);
        let positioner = self.positioner_of(positioner)?;
        let parent = match self.objects.get(&parent) {
            Some(&Object::XdgSurface(s)) if s != surface => Some(s),
            _ => None,
        };
        let shows = |s: &mut super::surface::Surface| {
            matches!(s.role, Role::Toplevel(_) | Role::Popup(_)) && s.popup.as_ref().is_none_or(|p| !p.dismissed)
        };
        let Some(parent) = parent.filter(|&p| self.surface(p).is_some_and(shows)) else {
            return Err(wire::fault(xdg, INVALID_POPUP_PARENT, "not a window or popup"));
        };
        if self.popups.len() >= POPUPS {
            return Err(wire::fault(xdg, wire::NO_MEMORY, "too many popups"));
        }
        self.give_role(surface, Role::Popup(new), xdg)?;
        self.add(new, Object::Popup(surface))?;
        self.popups.push(surface);
        if let Some(s) = self.surface(surface) {
            let popup =
                Popup { parent, positioner, place: [0; 4], grab: false, dismissed: false, shown: false, layer: None };
            (s.popup, s.configured) = (Some(alloc::boxed::Box::new(popup)), false);
        }
        Ok(())
    }

    pub(super) fn popup(&mut self, id: u32, surface: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let above = self.popups.iter().skip_while(|&&s| s != surface).skip(1).copied().collect::<Vec<_>>();
                if above
                    .iter()
                    .any(|&s| self.popup_of(s).is_some_and(|p| p.parent == surface && p.grab && !p.dismissed))
                {
                    return Err(wire::fault(id, NOT_THE_TOPMOST, "a popup above it is open"));
                }
                self.popups.retain(|&s| s != surface);
                self.forget_surface(surface);
                if let Some(s) = self.surface(surface) {
                    (s.popup, s.role, s.configured, s.content, s.size) = (None, Role::None, false, None, None);
                }
                self.remove(id);
                native::touch();
            }
            1 => {
                let (_seat, serial) = (args.uint()?, args.uint()?);
                // only for the program the user works with, and only for something the user just did there
                if self.focus.is_none() && self.pointed.is_none() || !self.inputs.contains(&serial) {
                    self.dismiss(surface);
                } else if let Some(popup) = self.popup_mut(surface) {
                    popup.grab = true;
                }
            }
            2 => {
                let (positioner, token) = (args.uint()?, args.uint()?);
                let positioner = self.positioner_of(positioner)?;
                if let Some(popup) = self.popup_mut(surface) {
                    popup.positioner = positioner;
                    self.configure_popup(surface, Some(token));
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub fn popup_of(&self, surface: u32) -> Option<&Popup> {
        match self.objects.get(&surface) {
            Some(Object::Surface(s)) => s.popup.as_deref(),
            _ => None,
        }
    }

    fn popup_mut(&mut self, surface: u32) -> Option<&mut Popup> {
        self.surface(surface).and_then(|s| s.popup.as_deref_mut())
    }

    /// Where the window geometry of a window or popup lies on the screen; `None` while it is not shown.
    pub fn screen_place(&self, mut surface: u32) -> Option<(i32, i32)> {
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..=POPUPS {
            let Some(Object::Surface(s)) = self.objects.get(&surface) else { return None };
            if let Some(popup) = &s.popup {
                (x, y) = (x.saturating_add(popup.place[0]), y.saturating_add(popup.place[1]));
                surface = popup.parent;
                continue;
            }
            let (left, top) = native::peek(s.window?, |w| w.place.shown.filter(|_| !w.place.minimised)).flatten()?;
            return Some((x.saturating_add(left), y.saturating_add(top)));
        }
        None
    }

    /// The desktop window the popup hangs on.
    pub fn window_of(&self, mut surface: u32) -> Option<u32> {
        for _ in 0..=POPUPS {
            let Some(Object::Surface(s)) = self.objects.get(&surface) else { break };
            match &s.popup {
                Some(popup) => surface = popup.parent,
                None => return s.window,
            }
        }
        None
    }

    /// `xdg_popup.configure` with the place the rules give, then `xdg_surface.configure`.
    pub fn configure_popup(&mut self, surface: u32, token: Option<u32>) {
        let Some(popup) = self.popup_of(surface) else { return };
        let (parent, positioner) = (popup.parent, popup.positioner);
        let (left, top) = self.screen_place(parent).unwrap_or((0, 0));
        let (width, height) = self.work;
        let place = positioner.place([-left, -top, width - left, height - top]);
        let serial = self.next_serial();
        let Some(s) = self.surface(surface) else { return };
        let (Some(xdg), Role::Popup(object)) = (s.xdg, s.role) else { return };
        (s.sent, s.configured) = (serial, true);
        if let Some(popup) = &mut s.popup {
            popup.place = place;
        }
        if let Some(token) = token {
            self.send(Event::new(object, 2).uint(token));
        }
        self.send(Event::new(object, 0).int(place[0]).int(place[1]).int(place[2]).int(place[3]));
        crate::gui::report("wayland: popup placed");
        self.send(Event::new(xdg, 0).uint(serial));
        native::touch();
    }

    pub fn compose_popup(&mut self, surface: u32) {
        let account = self.pixels.clone();
        native::touch();
        let Some(s) = self.surface(surface) else { return };
        let (size, stack) = (s.size, s.stack.len());
        let Some(popup) = s.popup.as_mut() else { return };
        (popup.shown, popup.layer) = (size.is_some() && !popup.dismissed, None);
        let Some((width, height)) = size.filter(|_| popup.shown && stack >= 2) else { return };
        let Some(mut image) = Image::clear(&account, width, height) else { return };
        self.draw_tree(&mut image, surface, 0, 0, 0);
        if let Some(popup) = self.popup_mut(surface) {
            popup.layer = Some(image);
        }
    }

    /// The popup whose grab holds: the newest.
    pub fn grabbing(&self) -> Option<u32> {
        self.popups.iter().rev().copied().find(|&s| self.popup_of(s).is_some_and(|p| p.grab && p.shown))
    }

    /// `popup_done` for the popup and those that hang on it, newest first.
    pub fn dismiss(&mut self, surface: u32) {
        let Some(Role::Popup(object)) = self.surface(surface).map(|s| s.role) else { return };
        let Some(popup) = self.popup_mut(surface).filter(|p| !p.dismissed) else { return };
        // first, so that no chain of popups can lead back here
        (popup.dismissed, popup.shown, popup.layer) = (true, false, None);
        self.dismiss_children(surface);
        self.forget_surface(surface);
        self.send(Event::new(object, 1));
        crate::gui::report("wayland: popup dismissed");
        native::touch();
    }

    pub fn dismiss_children(&mut self, surface: u32) {
        let children: Vec<u32> = self
            .popups
            .iter()
            .rev()
            .copied()
            .filter(|&s| self.popup_of(s).is_some_and(|p| p.parent == surface && !p.dismissed))
            .collect();
        for child in children {
            self.dismiss(child);
        }
    }

    /// Every popup that has a grab: the user turned to something else.
    pub fn dismiss_grabs(&mut self) {
        while let Some(surface) = self.grabbing() {
            self.dismiss(surface);
        }
    }
}

impl Conn {
    /// The picture of a popup that is shown, and where its corner lies on the screen.
    pub fn layer(&self, surface: u32) -> Option<(&Image, i32, i32)> {
        let Some(Object::Surface(s)) = self.objects.get(&surface) else { return None };
        let popup = s.popup.as_ref().filter(|p| p.shown)?;
        let image = popup.layer.as_ref().or(s.content.as_ref())?;
        let (x, y) = self.screen_place(surface)?;
        let (left, top) = s.origin();
        Some((image, x.saturating_sub(left), y.saturating_sub(top)))
    }

    pub fn content(&self, surface: u32) -> Option<&Image> {
        match self.objects.get(&surface) {
            Some(Object::Surface(s)) => s.content.as_ref(),
            _ => None,
        }
    }
}
