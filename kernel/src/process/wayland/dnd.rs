//! Drag and drop (`wl_data_device.start_drag`). While it lasts the pointer belongs to the server: the surface under it
//! is offered what is dragged, the two sides agree on an action (copy, move, ask), and releasing the button drops it
//! there or cancels it. The picture the source gave follows the pointer.

use super::conn::{Conn, Object};
use super::pointer::Pointer;
use super::surface::Role;
use super::wire::Event;
use super::*;

/// `wl_data_device_manager.dnd_action`.
const COPY: u32 = 1;
const MOVE: u32 = 2;
const ASK: u32 = 4;

struct Target {
    client: u64,
    surface: u32,
    /// The offers made to the client's data devices.
    offers: Vec<u32>,
}

pub struct Drag {
    id: u64,
    client: u64,
    /// None: the client drags within itself.
    source: Option<u32>,
    types: Vec<String>,
    actions: u32,
    icon: Option<u32>,
    target: Option<Target>,
    accepted: bool,
    /// The actions the target takes and the one it likes best.
    taken: (u32, u32),
    action: u32,
    /// Dropped: the target has yet to say it is done.
    dropped: bool,
}

/// The action both sides take: the target's favourite, else the first of copy, move and ask.
fn agreed(source: u32, (taken, favourite): (u32, u32)) -> u32 {
    let both = source & taken;
    if both & favourite != 0 {
        return favourite;
    }
    [COPY, MOVE, ASK].into_iter().find(|&a| both & a != 0).unwrap_or(0)
}

/// The surface of a client's window or popup at a point, and the point in it.
type Found = (u64, u32, (i32, i32));

impl Server {
    pub(super) fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| !d.dropped)
    }

    /// `start_drag`: only with the press the client still holds.
    pub(super) fn start_drag(&mut self, id: u64, source: Option<u32>, icon: Option<u32>) {
        let busy = self.dragging();
        let Some(conn) = self.client(id) else { return };
        let (types, actions) = match source.and_then(|s| conn.objects.get(&s)) {
            Some(Object::DataSource(s)) => (s.types.clone(), s.actions),
            _ => (Vec::new(), 0),
        };
        if busy {
            if let Some(source) = source {
                conn.send(Event::new(source, 2)); // cancelled
            }
            return;
        }
        conn.leave_pointer();
        conn.held = 0;
        // the picture starts with its corner at the pointer
        self.pressed = None;
        self.drags += 1;
        self.drag = Some(Drag {
            id: self.drags,
            client: id,
            source,
            types,
            actions,
            icon,
            target: None,
            accepted: false,
            taken: (0, 0),
            action: 0,
            dropped: false,
        });
    }

    fn surface_at(&self, event: &Pointer, covered: &dyn Fn(u32) -> bool) -> Option<Found> {
        if let Some((client, popup, (x, y))) = self.popup_at(event.at, covered) {
            let conn = &self.clients.iter().find(|c| c.id == client)?.conn;
            let (surface, x, y) = conn.hit(popup, x, y, 0)?;
            return Some((client, surface, (x, y)));
        }
        self.clients.iter().find_map(|client| {
            let root = client.conn.surface_of(event.window)?;
            let (left, top) = client.conn.screen_place(root)?;
            let Some(Object::Surface(s)) = client.conn.objects.get(&root) else { return None };
            let origin = s.origin();
            let (x, y) = (event.at.0 - left + origin.0, event.at.1 - top + origin.1);
            let (surface, x, y) = client.conn.hit(root, x, y, 0)?;
            Some((client.id, surface, (x, y)))
        })
    }

    /// A pointer event while something is dragged.
    pub(super) fn drag_pointer(&mut self, event: &Pointer, covered: &dyn Fn(u32) -> bool) {
        // without a source only the dragging client hears of it
        let found = self.surface_at(event, covered);
        let found = found.filter(|f| self.drag.as_ref().is_some_and(|d| d.source.is_some() || d.client == f.0));
        let now = self.drag.as_ref().and_then(|d| d.target.as_ref()).map(|t| (t.client, t.surface));
        if now != found.map(|f| (f.0, f.1)) {
            self.leave_target();
            if let Some((client, surface, at)) = found {
                self.enter_target(client, surface, at);
            }
        } else if let Some((client, _, (x, y))) = found
            && let Some(conn) = self.client(client)
        {
            for device in conn.devices() {
                conn.send(Event::new(device, 3).uint(seat::now()).fixed(x).fixed(y));
            }
        }
        crate::gui::native::touch();
        if event.buttons == 0 {
            self.drop_dragged();
        }
    }

    fn leave_target(&mut self) {
        let Some(drag) = &mut self.drag else { return };
        let Some(target) = drag.target.take() else { return };
        (drag.accepted, drag.action, drag.taken) = (false, 0, (0, 0));
        let (source, owner) = (drag.source, drag.client);
        if let Some(conn) = self.client(target.client) {
            for device in conn.devices() {
                conn.send(Event::new(device, 2));
            }
        }
        if let (Some(source), Some(conn)) = (source, self.client(owner)) {
            conn.send(Event::new(source, 0).uint(0)); // no type is wanted
        }
    }

    fn enter_target(&mut self, client: u64, surface: u32, (x, y): (i32, i32)) {
        let Some(drag) = &self.drag else { return };
        let (id, types, actions, with) = (drag.id, drag.types.clone(), drag.actions, drag.source.is_some());
        let Some(conn) = self.client(client) else { return };
        let serial = conn.next_serial();
        let mut offers = Vec::new();
        for device in conn.devices() {
            let offer = with.then(|| conn.add_server(Object::DragOffer(id))).flatten();
            if let Some(offer) = offer {
                conn.send(Event::new(device, 0).uint(offer));
                for mime in &types {
                    conn.send(Event::new(offer, 0).string(mime));
                }
                if conn.data_version >= 3 {
                    conn.send(Event::new(offer, 1).uint(actions));
                }
                offers.push(offer);
            }
            conn.send(Event::new(device, 1).uint(serial).uint(surface).fixed(x).fixed(y).uint(offer.unwrap_or(0)));
        }
        if let Some(drag) = &mut self.drag {
            drag.target = Some(Target { client, surface, offers });
        }
    }

    fn drop_dragged(&mut self) {
        let Some(drag) = &self.drag else { return };
        let Some(target) = drag.target.as_ref().map(|t| t.client) else { return self.cancel_drag() };
        // clients before version 3 negotiate no action: accepting is enough
        let old = self.client(target).is_some_and(|c| c.data_version < 3);
        let Some(drag) = &self.drag else { return };
        if drag.source.is_some() && !(drag.accepted && (old || drag.action != 0)) {
            return self.cancel_drag();
        }
        let (source, owner) = (drag.source, drag.client);
        if let Some(conn) = self.client(target) {
            for device in conn.devices() {
                conn.send(Event::new(device, 4));
            }
        }
        match (source, self.client(owner)) {
            (Some(source), Some(conn)) => {
                conn.send(Event::new(source, 3)); // dnd_drop_performed
                let v3 = conn.data_version >= 3;
                if let Some(drag) = &mut self.drag {
                    (drag.dropped, drag.icon) = (true, None);
                }
                // a source from before version 3 hears of no end
                if !v3 {
                    self.drag = None;
                }
            }
            _ => self.drag = None,
        }
        crate::gui::report("wayland: dropped");
    }

    pub(super) fn cancel_drag(&mut self) {
        self.leave_target();
        if let Some(drag) = self.drag.take()
            && let (Some(source), Some(conn)) = (drag.source, self.client(drag.client))
        {
            conn.send(Event::new(source, 2)); // cancelled
        }
        crate::gui::native::touch();
    }

    /// The drag ends if the client that made it is gone.
    pub(super) fn check_drag(&mut self) {
        if self.drag.as_ref().is_some_and(|d| !self.clients.iter().any(|c| c.id == d.client)) {
            self.cancel_drag();
        }
    }

    /// The drag `serial` is for the offers of the client it is over.
    fn target_drag(&mut self, client: u64, serial: u64) -> Option<&mut Drag> {
        self.drag.as_mut().filter(|d| d.id == serial && d.target.as_ref().is_some_and(|t| t.client == client))
    }

    pub(super) fn accept_drag(&mut self, client: u64, serial: u64, mime: String) {
        let Some(drag) = self.target_drag(client, serial) else { return };
        drag.accepted = drag.types.contains(&mime);
        let (source, owner, accepted) = (drag.source, drag.client, drag.accepted);
        if let (Some(source), Some(conn)) = (source, self.client(owner)) {
            let event = Event::new(source, 0);
            conn.send(if accepted { event.string(&mime) } else { event.uint(0) });
        }
    }

    pub(super) fn drag_actions(&mut self, client: u64, serial: u64, taken: (u32, u32)) {
        let Some(drag) = self.target_drag(client, serial) else { return };
        drag.taken = taken;
        let action = agreed(drag.actions, taken);
        if core::mem::replace(&mut drag.action, action) == action {
            return;
        }
        let (source, owner) = (drag.source, drag.client);
        let offers = drag.target.as_ref().map_or_else(Vec::new, |t| t.offers.clone());
        if let (Some(source), Some(conn)) = (source, self.client(owner)) {
            if conn.data_version >= 3 {
                conn.send(Event::new(source, 5).uint(action));
            }
        }
        if let Some(conn) = self.client(client) {
            for offer in offers {
                if matches!(conn.objects.get(&offer), Some(Object::DragOffer(_))) {
                    conn.send(Event::new(offer, 2).uint(action));
                }
            }
        }
    }

    pub(super) fn receive_dragged(&mut self, client: u64, serial: u64, mime: String, into: OpenFile) {
        let Some(drag) = self.target_drag(client, serial).filter(|d| d.types.contains(&mime)) else { return };
        let (source, owner) = (drag.source, drag.client);
        if let (Some(source), Some(conn)) = (source, self.client(owner)) {
            conn.send_with(Event::new(source, 1).string(&mime), into, conn::WAITING / 2);
        }
    }

    pub(super) fn finish_drag(&mut self, client: u64, serial: u64) {
        if self.target_drag(client, serial).is_none_or(|d| !d.dropped) {
            return;
        }
        if let Some(drag) = self.drag.take()
            && let (Some(source), Some(conn)) = (drag.source, self.client(drag.client))
        {
            conn.send(Event::new(source, 4)); // dnd_finished
            crate::gui::report("wayland: drag finished");
        }
    }

    /// The picture that is dragged and where to draw it for a pointer at (x, y).
    pub fn drag_icon(&self, (x, y): (i32, i32)) -> Option<(&Image, i32, i32)> {
        let drag = self.drag.as_ref().filter(|d| !d.dropped)?;
        let conn = &self.clients.iter().find(|c| c.id == drag.client)?.conn;
        let icon = drag.icon?;
        let Some(Object::Surface(s)) = conn.objects.get(&icon) else { return None };
        (s.role == Role::Icon).then_some(())?;
        Some((s.content.as_ref()?, x.saturating_add(s.position.0), y.saturating_add(s.position.1)))
    }
}

impl Conn {
    pub fn devices(&self) -> Vec<u32> {
        self.ids(|o| matches!(o, Object::DataDevice))
    }
}
