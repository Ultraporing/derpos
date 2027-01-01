//! The requests of the connection's own objects: `wl_display`, the registry with the globals, `wl_compositor`,
//! `wl_seat`, `wl_output`, and the dispatch to the rest.

use super::conn::{Conn, Object};
use super::wire::{self, Args, Event, Fault};
use super::*;

/// The globals: name (the index plus one), interface and version.
const GLOBALS: [(&str, u32); 8] = [
    ("wl_compositor", 4),
    ("wl_subcompositor", 1),
    ("wl_shm", 1),
    ("wl_seat", 5),
    ("wl_output", 2),
    ("xdg_wm_base", 3),
    ("wl_data_device_manager", 3),
    ("zxdg_decoration_manager_v1", 1),
];

impl Conn {
    pub fn request(&mut self, world: &World, id: u32, opcode: u16, mut args: Args) -> Result<(), Fault> {
        let Some(object) = self.objects.get(&id) else {
            return Err(wire::fault(1, wire::INVALID_OBJECT, "no such object"));
        };
        match object {
            Object::Display => self.display(opcode, &mut args),
            Object::Registry => self.registry(world, id, &mut args),
            Object::Compositor => match opcode {
                0 => {
                    let new = args.uint()?;
                    self.add(new, Object::Surface(Default::default()))
                }
                1 => {
                    let new = args.uint()?;
                    self.add(new, Object::Region(Default::default()))
                }
                _ => Err(unknown(id)),
            },
            Object::Region(_) => self.region(id, opcode, &mut args),
            Object::Subcompositor => self.subcompositor(id, opcode, &mut args),
            &Object::Subsurface(surface) => self.subsurface(id, surface, opcode, &mut args),
            Object::Shm => self.shm(id, opcode, &mut args),
            Object::Pool(_) => self.pool(id, opcode, &mut args),
            Object::Buffer(_) => {
                self.remove(id);
                Ok(())
            }
            Object::Surface(_) => self.surface_request(id, opcode, &mut args),
            Object::Seat(version) => {
                let version = *version;
                self.seat(id, opcode, &mut args, version)
            }
            Object::Pointer => self.pointer_request(id, opcode, &mut args),
            Object::Keyboard | Object::Output => {
                self.remove(id);
                Ok(())
            }
            Object::WmBase => self.wm_base(id, opcode, &mut args),
            Object::Positioner(_) => self.positioner(id, opcode, &mut args),
            &Object::XdgSurface(surface) => self.xdg_surface(id, surface, opcode, &mut args),
            &Object::Toplevel(surface) => self.toplevel(id, surface, opcode, &mut args),
            &Object::Popup(surface) => self.popup(id, surface, opcode, &mut args),
            Object::DecorationManager => self.decoration_manager(id, opcode, &mut args),
            Object::Decoration => {
                // always drawn by the desktop
                match opcode {
                    0 => self.remove(id),
                    _ => self.send(Event::new(id, 0).uint(2)),
                }
                Ok(())
            }
            Object::DataManager => self.data_manager(id, opcode, &mut args),
            Object::DataSource(_) => self.data_source(id, opcode, &mut args),
            Object::DataDevice => self.data_device(id, opcode, &mut args),
            &Object::DataOffer(serial) => self.data_offer(id, (serial, false), opcode, &mut args),
            &Object::DragOffer(serial) => self.data_offer(id, (serial, true), opcode, &mut args),
            Object::Callback => Err(unknown(id)),
        }
    }

    fn region(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => self.remove(id),
            1 | 2 => {
                let rect = [args.int()?, args.int()?, args.int()?, args.int()?];
                if let Some(Object::Region(region)) = self.objects.get_mut(&id) {
                    region.change(opcode == 1, rect);
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    fn display(&mut self, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let callback = args.uint()?;
                self.add(callback, Object::Callback)?;
                let serial = self.serial;
                self.send(Event::new(callback, 0).uint(serial));
                self.remove(callback);
                Ok(())
            }
            1 => {
                let registry = args.uint()?;
                self.add(registry, Object::Registry)?;
                for (index, (interface, version)) in GLOBALS.iter().enumerate() {
                    self.send(Event::new(registry, 0).uint(index as u32 + 1).string(interface).uint(*version));
                }
                Ok(())
            }
            _ => Err(unknown(1)),
        }
    }

    fn registry(&mut self, world: &World, registry: u32, args: &mut Args) -> Result<(), Fault> {
        let name = args.uint()?;
        let interface = args.string(64)?;
        let (version, id) = (args.uint()?, args.uint()?);
        let global = (name as usize).checked_sub(1).and_then(|i| GLOBALS.get(i));
        let Some(&(real, _)) = global.filter(|g| g.0 == interface && (1..=g.1).contains(&version)) else {
            return Err(wire::fault(registry, wire::INVALID_OBJECT, "no such global"));
        };
        let object = match real {
            "wl_compositor" => Object::Compositor,
            "wl_subcompositor" => Object::Subcompositor,
            "wl_shm" => Object::Shm,
            "wl_seat" => Object::Seat(version),
            "wl_output" => Object::Output,
            "xdg_wm_base" => Object::WmBase,
            "wl_data_device_manager" => Object::DataManager,
            _ => Object::DecorationManager,
        };
        self.add(id, object)?;
        match real {
            // ARGB8888 and XRGB8888
            "wl_shm" => {
                self.send(Event::new(id, 0).uint(0));
                self.send(Event::new(id, 0).uint(1));
            }
            "wl_data_device_manager" => self.data_version = version,
            "wl_seat" => {
                self.seat_version = version;
                self.send(Event::new(id, 0).uint(3)); // pointer and keyboard
                if version >= 2 {
                    self.send(Event::new(id, 1).string("seat0"));
                }
            }
            "wl_output" => self.output(id, version, world.screen),
            _ => {}
        }
        Ok(())
    }

    fn output(&mut self, id: u32, version: u32, (width, height): (i32, i32)) {
        let geometry = Event::new(id, 0).int(0).int(0).int(0).int(0).int(0);
        self.send(geometry.string("DerpOS").string("screen").int(0));
        self.send(Event::new(id, 1).uint(1).int(width).int(height).int(60_000));
        if version >= 2 {
            self.send(Event::new(id, 3).int(1));
            self.send(Event::new(id, 2));
        }
    }

    fn seat(&mut self, id: u32, opcode: u16, args: &mut Args, version: u32) -> Result<(), Fault> {
        match opcode {
            0 => {
                let new = args.uint()?;
                self.add(new, Object::Pointer)
            }
            1 => {
                let new = args.uint()?;
                self.add(new, Object::Keyboard)?;
                self.announce_keyboard(new, version);
                Ok(())
            }
            3 => {
                self.remove(id);
                Ok(())
            }
            _ => Err(unknown(id)),
        }
    }
}

pub fn unknown(object: u32) -> Fault {
    wire::fault(object, wire::INVALID_METHOD, "unknown request")
}
