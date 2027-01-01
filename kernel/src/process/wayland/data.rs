//! The clipboard (`wl_data_device_manager`): the client with the keyboard may set the selection, the client that has
//! the keyboard is offered it, and what it asks for goes from the source into its pipe. Drag and drop is not there.

use super::conn::{Conn, Object, Wish};
use super::globals::unknown;
use super::wire::{self, Args, Event, Fault};
use super::*;

/// The types one source may offer.
const TYPES: usize = 32;
const TYPE_LENGTH: usize = 128;

#[derive(Default)]
pub struct Source {
    pub types: Vec<String>,
}

impl Conn {
    pub(super) fn data_manager(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let new = args.uint()?;
                self.add(new, Object::DataSource(Source::default()))
            }
            1 => {
                let new = args.uint()?;
                self.add(new, Object::DataDevice)?;
                self.new_device = true;
                Ok(())
            }
            _ => Err(unknown(id)),
        }
    }

    pub(super) fn data_source(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let mime = args.string(TYPE_LENGTH)?;
                if let Some(Object::DataSource(source)) = self.objects.get_mut(&id)
                    && source.types.len() < TYPES
                {
                    source.types.push(mime);
                }
            }
            1 => {
                self.wishes.push(Wish::SourceGone(id));
                self.remove(id);
            }
            2 => {}
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn data_device(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let source = args.uint()?;
                if matches!(self.objects.get(&source), Some(Object::DataSource(_))) {
                    self.send(Event::new(source, 2)); // cancelled
                }
            }
            1 => {
                let source = args.uint()?;
                if source != 0 && !matches!(self.objects.get(&source), Some(Object::DataSource(_))) {
                    return Err(wire::fault(id, wire::INVALID_OBJECT, "not a data source"));
                }
                if self.wishes.len() < 8 {
                    self.wishes.push(Wish::Select((source != 0).then_some(source)));
                }
            }
            2 => self.remove(id),
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn data_offer(&mut self, id: u32, serial: u64, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            1 => {
                let mime = args.string(TYPE_LENGTH)?;
                let into = self.descriptor(id)?;
                // the writing end of a pipe, nothing that could carry itself
                let pipe = into.special.is_none() && into.pipe.as_ref().is_some_and(|e| e.write && e.out.is_none());
                if pipe && self.wishes.len() < 8 {
                    self.wishes.push(Wish::Receive { serial, mime, into });
                }
            }
            2 => self.remove(id),
            0 | 3 | 4 => {}
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    /// Tells the client's data devices what the selection is.
    pub fn offer(&mut self, selection: Option<(u64, &[String])>) {
        for device in self.ids(|o| matches!(o, Object::DataDevice)) {
            let Some((serial, types)) = selection else {
                self.send(Event::new(device, 5).uint(0));
                continue;
            };
            let Some(offer) = self.add_server(Object::DataOffer(serial)) else { continue };
            self.send(Event::new(device, 0).uint(offer));
            for mime in types {
                self.send(Event::new(offer, 0).string(mime));
            }
            self.send(Event::new(device, 5).uint(offer));
        }
    }
}
