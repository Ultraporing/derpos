//! One client: the server end of its socket, the objects it made and what waits to be sent. The client is hostile:
//! every count is bounded, a broken message ends the connection, and nothing here waits for the client.

use super::data::Source;
use super::popup::Positioner;
use super::region::Region;
use super::seat::Cursor;
use super::shm::{Buffer, Pool};
use super::surface::Surface;
use super::wire::{self, Args, Event, Fault};
use super::*;
use alloc::collections::{BTreeMap, VecDeque};

/// Objects one client may have.
const OBJECTS: usize = 2048;
/// Descriptors received and not yet used by a request.
const DESCRIPTORS: usize = 64;
/// Descriptors sent to a client that it has not taken: a few of all that may be under way.
const UNTAKEN: usize = 4;
/// Descriptors waiting in the server to be sent to one client.
pub const WAITING: usize = 64;
/// Bytes waiting for a client that does not read.
const OUTGOING: usize = 64 << 10;
/// Bytes of requests looked at in one round of the desktop.
const ROUND: usize = 64 << 10;
/// Ids from here on are the server's.
pub const SERVER_IDS: u32 = 0xFF00_0000;

pub enum Object {
    Display,
    Registry,
    Callback,
    Compositor,
    Shm,
    Pool(Pool),
    Buffer(Buffer),
    Surface(alloc::boxed::Box<Surface>),
    Region(Region),
    Subcompositor,
    /// `wl_subsurface` of the surface with this id.
    Subsurface(u32),
    Seat(u32),
    Pointer,
    Keyboard,
    Output,
    WmBase,
    Positioner(Positioner),
    /// `xdg_surface` of the surface with this id.
    XdgSurface(u32),
    /// `xdg_toplevel` and `xdg_popup` of the surface with this id.
    Toplevel(u32),
    Popup(u32),
    DecorationManager,
    Decoration,
    DataManager,
    DataSource(Source),
    DataDevice,
    /// A `wl_data_offer` of the selection with this serial number.
    DataOffer(u64),
    /// A `wl_data_offer` of the drag with this number.
    DragOffer(u64),
}

/// What a request needs from the other clients.
pub enum Wish {
    /// `wl_data_device.set_selection` with this source (None: nothing).
    Select(Option<u32>),
    /// `wl_data_offer.receive`: the selection `serial` as `mime` into the pipe.
    Receive {
        serial: u64,
        mime: String,
        into: OpenFile,
    },
    /// The selection's source was destroyed.
    SourceGone(u32),
    /// `wl_data_device.start_drag` with a press that holds.
    Drag {
        source: Option<u32>,
        icon: Option<u32>,
    },
    /// The target of the drag `serial` wants `mime` (empty: nothing).
    Accept {
        serial: u64,
        mime: String,
    },
    Actions {
        serial: u64,
        taken: (u32, u32),
    },
    ReceiveDragged {
        serial: u64,
        mime: String,
        into: OpenFile,
    },
    Finish {
        serial: u64,
    },
}

enum Out {
    Bytes(Vec<u8>),
    Descriptor(Vec<u8>, OpenFile),
}

/// A memory file (a pool) or the writing end of a pipe (the clipboard). Nothing else is kept: a socket in here
/// could be a connection to the server itself, which would then never hang up.
fn taken_by_requests(file: &OpenFile) -> bool {
    match &file.special {
        Some(fds::Special::Memory(_)) => true,
        Some(_) => false,
        None => file.pipe.as_ref().is_some_and(|e| e.write && e.out.is_none()),
    }
}

pub struct Conn {
    end: PipeEnd,
    /// The account memory for the client is charged to.
    pub account: Arc<AtomicU64>,
    pub objects: BTreeMap<u32, Object>,
    incoming: Vec<u8>,
    /// None stands for one of a kind that no request takes: the order stays.
    descriptors: VecDeque<Option<OpenFile>>,
    outgoing: VecDeque<Out>,
    queued: usize,
    pub serial: u32,
    pub wishes: Vec<Wish>,
    /// The surface with the keyboard, and the one the pointer is in.
    pub focus: Option<u32>,
    pub pointed: Option<u32>,
    /// The pointer buttons held, and the serial and surface of the last press.
    pub held: u32,
    pub press: Option<(u32, u32)>,
    /// The serials of the last keys and buttons.
    pub inputs: [u32; 8],
    pub cursor: Option<Cursor>,
    /// Surfaces that are popups, in the order they were made.
    pub popups: Vec<u32>,
    /// The screen without the taskbar.
    pub work: (i32, i32),
    /// The pixels of the pictures kept for this program (compose.rs).
    pub pixels: Arc<AtomicUsize>,
    pub modifiers: super::seat::Modifiers,
    pub seat_version: u32,
    /// The version of `wl_data_device_manager` the client bound.
    pub data_version: u32,
    /// A data device was made: it is told the selection.
    pub new_device: bool,
    /// The connection is to be closed (after what waits was sent).
    pub dead: bool,
}

impl Conn {
    pub fn new(end: PipeEnd, account: Arc<AtomicU64>, pixels: Arc<AtomicUsize>) -> Conn {
        let mut objects = BTreeMap::new();
        objects.insert(1, Object::Display);
        Conn {
            end,
            account,
            objects,
            incoming: Vec::new(),
            descriptors: VecDeque::new(),
            outgoing: VecDeque::new(),
            queued: 0,
            serial: 1,
            wishes: Vec::new(),
            focus: None,
            pointed: None,
            held: 0,
            press: None,
            inputs: [0; 8],
            cursor: None,
            popups: Vec::new(),
            work: (0, 0),
            pixels,
            modifiers: Default::default(),
            seat_version: 1,
            data_version: 1,
            new_device: false,
            dead: false,
        }
    }

    /// Has the client closed its end?
    pub fn hung_up(&self) -> bool {
        self.end.pipe.writers.load(Ordering::Acquire) == 0 && self.end.pipe.bytes.lock().is_empty()
    }

    pub fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    pub fn send(&mut self, event: Event) {
        let data = event.finish();
        self.queued += data.len();
        if self.queued > OUTGOING {
            self.dead = true;
            return;
        }
        match self.outgoing.back_mut() {
            Some(Out::Bytes(bytes)) if bytes.len() + data.len() <= wire::MAX_MESSAGE => bytes.extend(data),
            _ => self.outgoing.push_back(Out::Bytes(data)),
        }
    }

    /// An event with a descriptor. False if `most` of those wait already: it is not sent, and the file is closed.
    pub fn send_with(&mut self, event: Event, file: OpenFile, most: usize) -> bool {
        if self.outgoing.iter().filter(|o| matches!(o, Out::Descriptor(..))).count() >= most {
            return false;
        }
        let data = event.finish();
        self.queued += data.len();
        if self.queued > OUTGOING {
            self.dead = true;
        } else {
            self.outgoing.push_back(Out::Descriptor(data, file));
        }
        true
    }

    /// Moves what waits into the client's socket, as far as there is room.
    pub fn flush(&mut self) {
        let Some(target) = self.end.target().cloned() else { return };
        let mut wrote = false;
        while let Some(out) = self.outgoing.pop_front() {
            match out {
                Out::Bytes(data) => {
                    let mut bytes = target.bytes.lock();
                    if bytes.len() + data.len() > PIPE_SIZE
                        || crate::mem::spare() < PIPE_SIZE
                        || bytes.try_reserve(data.len()).is_err()
                    {
                        drop(bytes);
                        self.outgoing.push_front(Out::Bytes(data));
                        break;
                    }
                    self.queued -= data.len();
                    bytes.extend(data);
                    target.added.fetch_add(1, Ordering::AcqRel);
                }
                Out::Descriptor(data, file) if target.rights.lock().len() >= UNTAKEN => {
                    self.outgoing.push_front(Out::Descriptor(data, file));
                    break;
                }
                Out::Descriptor(data, file) => match target.put_passing(&data, sock::Passed::of_server(file)) {
                    Ok(()) => self.queued -= data.len(),
                    Err(back) => {
                        if let Some(file) = back.take().pop() {
                            self.outgoing.push_front(Out::Descriptor(data, file));
                        }
                        break;
                    }
                },
            }
            wrote = true;
        }
        if wrote {
            task::wake(key(&*target));
        }
    }

    /// Reads what the client sent and handles the complete messages.
    pub fn read(&mut self, world: &World) {
        let mut taken = 0;
        self.work = (world.screen.0, world.screen.1 - world.taskbar);
        while !self.dead && taken < ROUND {
            let (data, _, passed) = self.end.pipe.take_passed(ROUND - taken, false);
            if let Some(passed) = passed {
                for file in passed.take() {
                    // more than any client sends ahead of the requests that use them
                    if self.descriptors.len() >= DESCRIPTORS {
                        self.fail(wire::fault(1, wire::NO_MEMORY, "too many descriptors"));
                        return;
                    }
                    self.descriptors.push_back(Some(file).filter(taken_by_requests));
                }
            }
            if data.is_empty() {
                break;
            }
            taken += data.len();
            self.incoming.extend_from_slice(&data);
            task::wake(key(&*self.end.pipe)); // room for a waiting writer
            self.handle(world);
        }
    }

    fn handle(&mut self, world: &World) {
        let data = core::mem::take(&mut self.incoming);
        let mut at = 0;
        while !self.dead && data.len() - at >= wire::HEADER {
            let object = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            let word = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap());
            let (length, opcode) = ((word >> 16) as usize, word as u16);
            if !(wire::HEADER..=wire::MAX_MESSAGE).contains(&length) || length % 4 != 0 {
                self.fail(wire::fault(object, wire::INVALID_METHOD, "bad message length"));
                return;
            }
            if data.len() - at < length {
                break;
            }
            let args = Args::new(object, &data[at + wire::HEADER..at + length]);
            if let Err(fault) = self.request(world, object, opcode, args) {
                self.fail(fault);
                return;
            }
            at += length;
        }
        self.incoming = data[at..].to_vec();
    }

    /// `wl_display.error`, then the connection ends.
    pub fn fail(&mut self, fault: Fault) {
        self.queued = 0;
        self.outgoing.clear();
        self.send(Event::new(1, 0).uint(fault.object).uint(fault.code).string(fault.text));
        self.dead = true;
        crate::gui::report(&alloc::format!("wayland: client error: {}", fault.text));
    }

    /// A new object under an id the client chose.
    pub fn add(&mut self, id: u32, object: Object) -> Result<(), Fault> {
        if id == 0 || id >= SERVER_IDS || self.objects.contains_key(&id) {
            return Err(wire::fault(id, wire::INVALID_OBJECT, "bad new id"));
        }
        if self.objects.len() >= OBJECTS {
            return Err(wire::fault(id, wire::NO_MEMORY, "too many objects"));
        }
        self.objects.insert(id, object);
        Ok(())
    }

    /// A new object of the server's own. The lowest free id: libwayland accepts no gaps.
    pub fn add_server(&mut self, object: Object) -> Option<u32> {
        if self.objects.len() >= OBJECTS {
            return None;
        }
        let mut id = SERVER_IDS;
        for &used in self.objects.range(SERVER_IDS..).map(|(used, _)| used) {
            if used != id {
                break;
            }
            id += 1;
        }
        self.objects.insert(id, object);
        Some(id)
    }

    /// Removes an object; the client may use its id again.
    pub fn remove(&mut self, id: u32) {
        if self.objects.remove(&id).is_some() && id < SERVER_IDS {
            self.send(Event::new(1, 1).uint(id));
        }
    }

    pub fn descriptor(&mut self, object: u32) -> Result<OpenFile, Fault> {
        self.descriptors
            .pop_front()
            .flatten()
            .ok_or_else(|| wire::fault(object, wire::INVALID_METHOD, "descriptor missing"))
    }

    pub fn surface(&mut self, id: u32) -> Option<&mut Surface> {
        match self.objects.get_mut(&id) {
            Some(Object::Surface(surface)) => Some(surface),
            _ => None,
        }
    }

    /// The ids of the objects `wanted` picks.
    pub fn ids(&self, wanted: impl Fn(&Object) -> bool) -> Vec<u32> {
        self.objects.iter().filter(|(_, o)| wanted(o)).map(|(&id, _)| id).collect()
    }
}
