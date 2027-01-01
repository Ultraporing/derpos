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
/// Clients at a time.
const CLIENTS: usize = 16;
/// The owner numbers of the clients' windows in `gui::native`: no process has them.
const OWNERS: u32 = 0xFFFF_0000;

/// Connections the desktop has not taken yet.
static PENDING: Lock<Vec<(PipeEnd, Arc<AtomicU64>)>> = Lock::new(Vec::new());
static CONNECTED: AtomicUsize = AtomicUsize::new(0);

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
            let mut pending = PENDING.lock();
            if pending.len() + CONNECTED.load(Ordering::Acquire) >= CLIENTS {
                return ECONNREFUSED;
            }
            pending.push((far, self.own.gpu.clone()));
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        (file.special, file.pipe) = (None, Some(near));
        0
    }
}

struct Client {
    conn: Conn,
    owner: u32,
}

struct Selection {
    serial: u64,
    owner: u32,
    source: u32,
    types: Vec<String>,
}

/// The compositor of a running desktop. Dropping it ends every connection.
#[derive(Default)]
pub struct Server {
    clients: Vec<Client>,
    selection: Option<Selection>,
    selections: u64,
    accepted: u32,
    layout: usize,
    framed: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        // dropped outside the lock: a pipe end wakes its other side
        let pending = core::mem::take(&mut *PENDING.lock());
        drop(pending);
        for client in &mut self.clients {
            client.close();
        }
        CONNECTED.store(0, Ordering::Release);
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
        let pending = core::mem::take(&mut *PENDING.lock());
        for (end, account) in pending {
            self.accepted = (self.accepted + 1) % 0x8000;
            let owner = OWNERS + self.accepted;
            crate::gui::report("wayland: client connected");
            self.clients.push(Client { conn: Conn::new(end, account), owner });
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
                focused = Some(client.owner);
            }
            wishes.extend(conn.wishes.drain(..).map(|w| (client.owner, w)));
        }
        if let Some(owner) = focused {
            self.offer_to(owner);
        }
        for (owner, wish) in wishes {
            self.grant(owner, wish);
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
        CONNECTED.store(self.clients.len(), Ordering::Release);
        if self.selection.as_ref().is_some_and(|s| !self.clients.iter().any(|c| c.owner == s.owner)) {
            self.selection = None;
        }
    }

    fn client(&mut self, owner: u32) -> Option<&mut Conn> {
        self.clients.iter_mut().find(|c| c.owner == owner).map(|c| &mut c.conn)
    }

    fn offer_to(&mut self, owner: u32) {
        let selection = self.selection.as_ref().map(|s| (s.serial, s.types.as_slice()));
        if let Some(client) = self.clients.iter_mut().find(|c| c.owner == owner) {
            client.conn.offer(selection);
        }
    }

    fn grant(&mut self, owner: u32, wish: Wish) {
        match wish {
            Wish::Select(source) => self.select(owner, source),
            Wish::SourceGone(source) => {
                if self.selection.as_ref().is_some_and(|s| (s.owner, s.source) == (owner, source)) {
                    self.selection = None;
                }
            }
            Wish::Receive { serial, mime, into } => {
                let Some(s) = self.selection.as_ref().filter(|s| s.serial == serial && s.types.contains(&mime)) else {
                    return; // dropping the pipe end says end of data
                };
                let (from, source) = (s.owner, s.source);
                if let Some(conn) = self.client(from) {
                    conn.send_with(wire::Event::new(source, 1).string(&mime), into);
                }
            }
        }
    }

    /// Only the client with the keyboard sets the selection.
    fn select(&mut self, owner: u32, source: Option<u32>) {
        let Some(conn) = self.client(owner) else { return };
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
            && (old.owner, Some(old.source)) != (owner, source)
            && let Some(conn) = self.client(old.owner)
        {
            conn.send(wire::Event::new(old.source, 2)); // cancelled
        }
        self.selections += 1;
        if let (Some(source), Some(types)) = (source, types) {
            self.selection = Some(Selection { serial: self.selections, owner, source, types });
        }
        self.offer_to(owner);
    }
}
