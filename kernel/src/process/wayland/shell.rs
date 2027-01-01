//! `xdg_wm_base`: toplevel windows and popups, and the decoration manager. The desktop draws every window's frame.

use super::conn::{Conn, Object};
use super::globals::unknown;
use super::surface;
use super::wire::{self, Args, Event, Fault};
use super::*;

/// The longest title kept.
const TITLE: usize = 128;

impl Conn {
    pub(super) fn wm_base(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => self.remove(id),
            1 => {
                let new = args.uint()?;
                self.add(new, Object::Positioner)?;
            }
            2 => {
                let (new, surface) = (args.uint()?, args.uint()?);
                let free = self.surface(surface).is_some_and(|s| s.xdg.is_none() && !s.cursor);
                if !free {
                    return Err(wire::fault(id, 0, "the surface has a role"));
                }
                self.add(new, Object::XdgSurface(surface))?;
                if let Some(s) = self.surface(surface) {
                    s.xdg = Some(new);
                }
            }
            3 => {} // pong
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn xdg_surface(&mut self, id: u32, surface: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                if let Some(s) = self.surface(surface) {
                    s.xdg = None;
                }
                self.remove(id);
            }
            1 => {
                let new = args.uint()?;
                if self.surface(surface).is_none_or(|s| s.toplevel.is_some()) {
                    return Err(wire::fault(id, 1, "no surface, or it is a window already"));
                }
                self.add(new, Object::Toplevel(surface))?;
                if let Some(s) = self.surface(surface) {
                    s.toplevel = Some(new);
                }
            }
            2 => {
                // popups (menus) are dismissed at once
                let new = args.uint()?;
                self.add(new, Object::Popup)?;
                self.send(Event::new(new, 1));
            }
            3 => {
                let geometry = [args.int()?, args.int()?, args.int()?, args.int()?];
                if let Some(s) = self.surface(surface) {
                    s.geometry = (geometry[2] > 0 && geometry[3] > 0).then_some(geometry);
                }
            }
            4 => {
                let serial = args.uint()?;
                if let Some(s) = self.surface(surface) {
                    s.acked = serial;
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn toplevel(&mut self, id: u32, surface_id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                if let Some(s) = self.surface(surface_id) {
                    s.close_window();
                    (s.toplevel, s.configured, s.title) = (None, false, String::new());
                }
                self.remove(id);
            }
            2 => {
                let title = args.string(TITLE)?;
                if let Some(s) = self.surface(surface_id) {
                    s.title = title;
                    surface::retitle(s);
                }
            }
            // maximise and full screen are the user's: the client is told what it has
            9..=12 => self.configure(surface_id),
            13 => {
                if let Some(s) = self.surface(surface_id) {
                    surface::minimise(s);
                }
            }
            // parent, app id, menu, move, resize, size limits
            1 | 3..=8 => {}
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    /// `xdg_toplevel.configure` with the size the user gave and what the window is, then `xdg_surface.configure`.
    pub fn configure(&mut self, id: u32) {
        let serial = self.next_serial();
        let active = self.focus == Some(id);
        let Some(s) = self.surface(id) else { return };
        let (Some(xdg), Some(toplevel)) = (s.xdg, s.toplevel) else { return };
        let (width, height) = s.wanted;
        let states: Vec<u32> = [(s.maximised, 1), (active, 4)].iter().filter(|w| w.0).map(|w| w.1).collect();
        (s.sent, s.configured) = (serial, true);
        self.send(Event::new(toplevel, 0).int(width).int(height).array(&states));
        self.send(Event::new(xdg, 0).uint(serial));
    }

    pub(super) fn decoration_manager(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => self.remove(id),
            1 => {
                let new = args.uint()?;
                self.add(new, Object::Decoration)?;
                self.send(Event::new(new, 0).uint(2)); // server side
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }
}
