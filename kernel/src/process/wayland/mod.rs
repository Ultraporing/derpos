//! A Wayland compositor in the kernel: Linux programs (32 and 64 bit) open windows on the DerpOS desktop the way they
//! do on Linux. A program connects to `$XDG_RUNTIME_DIR/wayland-0` while the desktop runs; the desktop's thread serves
//! every client in its loop, so a client never makes the kernel wait. Pictures come in shared memory (`memfd`) and are
//! copied into the program windows of `gui::native`. Everything a client sends is checked (docs/linux-programs.md).

mod compose;
mod conn;
mod data;
mod dnd;
mod globals;
mod keymap;
mod output;
mod pointer;
mod popup;
mod region;
mod seat;
mod selection;
mod shell;
mod shm;
mod subsurface;
mod surface;
mod wire;

use super::*;
use crate::sync::Lock;
pub use compose::{Image, over_pixel};
use conn::{Conn, Object, Wish};
pub use pointer::Pointer;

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
    pub taskbar: i32,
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

/// The compositor of a running desktop. Dropping it ends every connection.
#[derive(Default)]
pub struct Server {
    clients: Vec<Client>,
    clipboard: selection::Clipboard,
    accepted: u64,
    layout: usize,
    framed: u64,
    /// The popup under the pointer, the one a button went down in, and a click that only dismissed popups.
    over: Option<(u64, u32)>,
    pressed: Option<(u64, u32)>,
    swallow: bool,
    drag: Option<dnd::Drag>,
    drags: u64,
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
            let same = self.clients.iter().find(|c| Arc::ptr_eq(&c.conn.account, &account));
            let (same, pixels) = (same.map(|c| c.owner), same.map_or_else(Default::default, |c| c.conn.pixels.clone()));
            let free = || (OWNERS + 1..).find(|n| !self.clients.iter().any(|c| c.owner == *n));
            let Some(owner) = same.or_else(free) else { continue };
            crate::gui::report("wayland: client connected");
            self.clients.push(Client { conn: Conn::new(end, account, pixels), id: self.accepted, owner });
        }
    }

    /// One round: requests, input, pictures and answers. `focus` is the program window the desktop types into,
    /// `pointer` the one under the pointer.
    pub fn tick(&mut self, world: World, focus: Option<u32>, pointer: Option<u32>) {
        self.accept();
        self.serve_clipboard();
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
            let popup = self.over.filter(|o| o.0 == client.id).map(|o| o.1);
            conn.pointer_root(popup.or_else(|| conn.surface_of(pointer)));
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
        self.check_drag();
        if self.owner_gone() {
            self.forget_selection();
        }
    }

    fn client(&mut self, id: u64) -> Option<&mut Conn> {
        self.clients.iter_mut().find(|c| c.id == id).map(|c| &mut c.conn)
    }

    fn grant(&mut self, id: u64, wish: Wish) {
        match wish {
            Wish::Select(source) => self.select(id, source),
            Wish::SourceGone(source) => self.source_gone(id, source),
            Wish::Receive { serial, mime, into } => self.receive(serial, mime, into),
            Wish::Drag { source, icon } => self.start_drag(id, source, icon),
            Wish::Accept { serial, mime } => self.accept_drag(id, serial, mime),
            Wish::Actions { serial, taken } => self.drag_actions(id, serial, taken),
            Wish::ReceiveDragged { serial, mime, into } => self.receive_dragged(id, serial, mime, into),
            Wish::Finish { serial } => self.finish_drag(id, serial),
        }
    }
}
