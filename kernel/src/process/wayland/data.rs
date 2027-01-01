//! The clipboard (`wl_data_device_manager`): the client with the keyboard may set the selection, the client that has
//! the keyboard is offered it, and what it asks for goes from the source into its pipe. Drag and drop is not there.

use super::conn::{Conn, Object, Wish};
use super::globals::unknown;
use super::surface::Role;
use super::wire::{self, Args, Event, Fault};
use super::*;

/// The types one source may offer.
const TYPES: usize = 32;
const TYPE_LENGTH: usize = 128;

#[derive(Default)]
pub struct Source {
    pub types: Vec<String>,
    /// The actions a drag of it may end with.
    pub actions: u32,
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
            2 => {
                let actions = args.uint()?;
                if let Some(Object::DataSource(source)) = self.objects.get_mut(&id) {
                    source.actions = actions & 7;
                }
            }
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    pub(super) fn data_device(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let (source, origin, icon, serial) = (args.uint()?, args.uint()?, args.uint()?, args.uint()?);
                let has = source != 0 && matches!(self.objects.get(&source), Some(Object::DataSource(_)));
                if source != 0 && !has || self.surface(origin).is_none() {
                    return Err(wire::fault(id, wire::INVALID_OBJECT, "not a source and a surface"));
                }
                if icon != 0 {
                    self.give_role(icon, Role::Icon, id)?;
                }
                // the press the drag comes from must still be held
                if self.held == 0 || self.press.is_none_or(|p| p.0 != serial) {
                    if has {
                        self.send(Event::new(source, 2)); // cancelled
                    }
                } else if self.wishes.len() < super::conn::WAITING {
                    let (source, icon) = (has.then_some(source), (icon != 0).then_some(icon));
                    self.wishes.push(Wish::Drag { source, icon });
                }
            }
            1 => {
                let source = args.uint()?;
                if source != 0 && !matches!(self.objects.get(&source), Some(Object::DataSource(_))) {
                    return Err(wire::fault(id, wire::INVALID_OBJECT, "not a data source"));
                }
                if self.wishes.len() < super::conn::WAITING {
                    self.wishes.push(Wish::Select((source != 0).then_some(source)));
                }
            }
            2 => self.remove(id),
            _ => return Err(unknown(id)),
        }
        Ok(())
    }

    /// An offer of the selection `serial`, or (`dragged`) of the drag of that number.
    pub(super) fn data_offer(
        &mut self,
        id: u32,
        (serial, dragged): (u64, bool),
        opcode: u16,
        args: &mut Args,
    ) -> Result<(), Fault> {
        let wish = match opcode {
            0 => {
                let _serial = args.uint()?;
                let mime = args.string(TYPE_LENGTH)?;
                dragged.then_some(Wish::Accept { serial, mime })
            }
            1 => {
                let mime = args.string(TYPE_LENGTH)?;
                let into = self.descriptor(id)?;
                // not a pool: the writing end of a pipe
                into.special.is_none().then_some(match dragged {
                    true => Wish::ReceiveDragged { serial, mime, into },
                    false => Wish::Receive { serial, mime, into },
                })
            }
            2 => {
                self.remove(id);
                None
            }
            3 => dragged.then_some(Wish::Finish { serial }),
            4 => {
                let taken = (args.uint()? & 7, args.uint()? & 7);
                dragged.then_some(Wish::Actions { serial, taken })
            }
            _ => return Err(unknown(id)),
        };
        if self.wishes.len() < super::conn::WAITING {
            self.wishes.extend(wish);
        }
        Ok(())
    }
}
