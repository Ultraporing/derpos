//! A Wayland compositor in the kernel: Linux programs (32 and 64 bit) open windows on the DerpOS desktop the way they
//! do on Linux. A program connects to `$XDG_RUNTIME_DIR/wayland-0` while the desktop runs; the desktop's thread serves
//! every client in its loop, so a client never makes the kernel wait. Pictures come in shared memory (`memfd`) and are
//! copied into the program windows of `gui::native`. Everything a client sends is checked (docs/linux-programs.md).

mod conn;
mod data;
mod globals;
mod keymap;
mod seat;
mod shell;
mod shm;
mod surface;
mod wire;

use super::*;
use crate::sync::Lock;
use conn::{Conn, Object, Wish};

/// The socket programs connect to.
pub(super) const SOCKET: &str = "/run/user/0/wayland-0";
/// The owner numbers of the clients' windows in `gui::native`: no process has them. All connections of one program
/// share one, and with it its limits of windows and pixels.
const OWNERS: u32 = 0xFFFF_0000;

/// The connections: those the desktop has not taken yet, and how many it serves. One lock, so that the limit holds.
struct Gate {
    pending: Vec<(PipeEnd, Arc<AtomicU64>)>,
    served: usize,
}

static GATE: Lock<Gate> = Lock::new(Gate { pending: Vec::new(), served: 0 });

/// What the clients are told about the desktop.
pub struct World {
    pub screen: (i32, i32),
}

/// The folders programs of a desktop expect to find, whatever volume is current: where the socket lies, and the XKB
/// data folder, which libxkbcommon wants to see before it makes a context (the keymap comes from `wl_keyboard`).
pub(super) fn folder(path: &str) -> bool {
    matches!(path.trim_end_matches('/'), "/run/user/0" | "/usr/share/X11/xkb")
}

impl Process {
    /// `connect` to the compositor: the descriptor becomes the client's end of the connection.
    pub(super) fn wayland_connect(&mut self, descriptor: u64, nonblock: bool) -> i64 {
        const ECONNREFUSED: i64 = -111;
        if !crate::gui::active() {
            return ECONNREFUSED;
        }
        let (out, back) = (Pipe::of_type(false), Pipe::of_type(false));
        let near = PipeEnd::build(&back, false, Some(&out));
        let far = PipeEnd::build(&out, false, Some(&back));
        near.nonblock.store(nonblock, Ordering::Release);
        {
            let mut gate = GATE.lock();
            if gate.pending.len() + gate.served >= crate::limits::wayland_clients() {
                return ECONNREFUSED;
            }
            gate.pending.push((far, self.own.gpu.clone()));
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        (file.special, file.pipe) = (None, Some(near));
        0
    }
}

struct Client {
    conn: Conn,
    /// Never used twice.
    id: u64,
    /// The program's number for its windows.
    owner: u32,
}

struct Selection {
    serial: u64,
    client: u64,
    source: u32,
    types: Vec<String>,
}

/// The compositor of a running desktop. Dropping it ends every connection.
#[derive(Default)]
pub struct Server {
    clients: Vec<Client>,
    selection: Option<Selection>,
    selections: u64,
    accepted: u64,
    layout: usize,
    framed: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        // dropped outside the lock: a pipe end wakes its other side
        let pending = {
            let mut gate = GATE.lock();
            gate.served = 0;
            core::mem::take(&mut gate.pending)
        };
        drop(pending);
        for client in &mut self.clients {
            client.close();
        }
    }
}

impl Client {
    fn close(&mut self) {
        for id in self.conn.ids(|o| matches!(o, Object::Surface(_))) {
            if let Some(surface) = self.conn.surface(id) {
                surface.close_window();
            }
        }
    }
}

impl Server {
    fn accept(&mut self) {
        let pending = {
            let mut gate = GATE.lock();
            gate.served = self.clients.len() + gate.pending.len();
            core::mem::take(&mut gate.pending)
        };
        for (end, account) in pending {
            self.accepted += 1;
            // the program's number if it is connected already, else one no connected program has
            let same = self.clients.iter().find(|c| Arc::ptr_eq(&c.conn.account, &account)).map(|c| c.owner);
            let free = || (OWNERS + 1..).find(|n| !self.clients.iter().any(|c| c.owner == *n));
            let Some(owner) = same.or_else(free) else { continue };
            crate::gui::report("wayland: client connected");
            self.clients.push(Client { conn: Conn::new(end, account), id: self.accepted, owner });
        }
    }

    /// One round: requests, input, pictures and answers. `focus` is the program window the desktop types into,
    /// `pointer` the one under the pointer.
    pub fn tick(&mut self, screen: (i32, i32), focus: Option<u32>, pointer: Option<u32>) {
        self.accept();
        let world = World { screen };
        let layout = crate::keymap::current();
        let relaid = core::mem::replace(&mut self.layout, layout) != layout;
        // a picture every 16 ms at most
        let now = cpu::ticks();
        let frame = now - self.framed >= cpu::TIMER_HZ / 60;
        if frame {
            self.framed = now;
        }
        let mut wishes = Vec::new();
        let mut focused = None;
        let selected = self.selection.is_some();
        for client in &mut self.clients {
            let conn = &mut client.conn;
            conn.read(&world);
            if relaid {
                conn.send_keymaps();
            }
            conn.pointer_window(pointer);
            conn.input();
            let gained = conn.focus_window(focus);
            conn.present(client.owner);
            if frame {
                conn.frames_done(seat::now());
            }
            if gained || core::mem::take(&mut conn.new_device) && conn.focus.is_some() {
                focused = Some(client.id);
            }
            wishes.extend(conn.wishes.drain(..).map(|w| (client.id, w)));
        }
        if let Some(id) = focused {
            self.offer_to(id);
        }
        for (id, wish) in wishes {
            self.grant(id, wish);
        }
        self.clients.retain_mut(|client| {
            client.conn.flush();
            let gone = client.conn.dead || client.conn.hung_up();
            if gone {
                client.close();
                crate::gui::report("wayland: client gone");
            }
            !gone
        });
        GATE.lock().served = self.clients.len();
        if self.selection.as_ref().is_some_and(|s| !self.clients.iter().any(|c| c.id == s.client)) {
            self.selection = None;
        }
        // whoever has the keyboard hears that there is nothing to paste any more
        if selected
            && self.selection.is_none()
            && let Some(client) = self.clients.iter_mut().find(|c| c.conn.focus.is_some())
        {
            client.conn.offer(None);
            client.conn.flush();
        }
    }

    fn client(&mut self, id: u64) -> Option<&mut Conn> {
        self.clients.iter_mut().find(|c| c.id == id).map(|c| &mut c.conn)
    }

    fn offer_to(&mut self, id: u64) {
        let selection = self.selection.as_ref().map(|s| (s.serial, s.types.as_slice()));
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == id) {
            client.conn.offer(selection);
        }
    }

    fn grant(&mut self, id: u64, wish: Wish) {
        match wish {
            Wish::Select(source) => self.select(id, source),
            Wish::SourceGone(source) => {
                if self.selection.as_ref().is_some_and(|s| (s.client, s.source) == (id, source)) {
                    self.selection = None;
                }
            }
            Wish::Receive { serial, mime, into } => {
                let Some(s) = self.selection.as_ref().filter(|s| s.serial == serial && s.types.contains(&mime)) else {
                    return; // dropping the pipe end says end of data
                };
                let (from, source) = (s.client, s.source);
                if let Some(conn) = self.client(from) {
                    // another client's doing: what does not fit is dropped, and the source stays
                    conn.send_with(wire::Event::new(source, 1).string(&mime), into, conn::WAITING / 2);
                }
            }
        }
    }

    /// Only the client with the keyboard sets the selection.
    fn select(&mut self, id: u64, source: Option<u32>) {
        let Some(conn) = self.client(id) else { return };
        if conn.focus.is_none() {
            if let Some(source) = source {
                conn.send(wire::Event::new(source, 2));
            }
            return;
        }
        let types = source.and_then(|id| match conn.objects.get(&id) {
            Some(Object::DataSource(s)) => Some(s.types.clone()),
            _ => None,
        });
        if let Some(old) = self.selection.take()
            && (old.client, Some(old.source)) != (id, source)
            && let Some(conn) = self.client(old.client)
        {
            conn.send(wire::Event::new(old.source, 2)); // cancelled
        }
        self.selections += 1;
        if let (Some(source), Some(types)) = (source, types) {
            self.selection = Some(Selection { serial: self.selections, client: id, source, types });
        }
        self.offer_to(id);
    }
}
