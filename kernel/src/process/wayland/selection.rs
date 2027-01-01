//! The selection: what a client offers the others (`wl_data_device.set_selection`), and the clipboard of DerpOS,
//! which is the same text. A client's text is read from it as soon as it offers some; text set elsewhere is offered to
//! the clients by the server itself. Both pipes are served a piece a round: nothing waits for a program.

use super::conn::{Conn, Object};
use super::wire::Event;
use super::*;
use crate::clipboard;

/// The types under which text travels, the best first.
const TEXT: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// Pipes the server writes the clipboard into at once.
const FEEDS: usize = 8;
/// How long a program has to hand over or take the text.
const PATIENCE: u64 = 10 * cpu::TIMER_HZ;

enum Owner {
    Client {
        client: u64,
        source: u32,
    },
    /// The text of the DerpOS clipboard.
    System(Arc<String>),
}

struct Selection {
    serial: u64,
    owner: Owner,
    types: Vec<String>,
}

/// A client's text on its way in.
struct Fetch {
    from: PipeEnd,
    data: Vec<u8>,
    until: u64,
    /// `clipboard::generation` when it was asked for: a copy made since then wins.
    generation: u64,
}

/// The clipboard's text on its way to a client.
struct Feed {
    into: PipeEnd,
    text: Arc<String>,
    sent: usize,
    until: u64,
}

#[derive(Default)]
pub struct Clipboard {
    selection: Option<Selection>,
    serials: u64,
    /// `clipboard::generation` of what the selection is.
    seen: u64,
    /// The selection's source is gone: the clipboard's text is to be offered in its place.
    lost: bool,
    fetch: Option<Fetch>,
    feeds: Vec<Feed>,
}

impl Clipboard {
    /// What a client that has the keyboard is offered.
    pub fn offer(&self) -> Option<(u64, &[String])> {
        self.selection.as_ref().map(|s| (s.serial, s.types.as_slice()))
    }

    fn next(&mut self, owner: Owner, types: Vec<String>) {
        self.serials += 1;
        self.lost = false;
        self.selection = Some(Selection { serial: self.serials, owner, types });
    }

    /// The source (client, object) of a selection that a client made.
    fn source(&self) -> Option<(u64, u32)> {
        match self.selection.as_ref()?.owner {
            Owner::Client { client, source } => Some((client, source)),
            Owner::System(_) => None,
        }
    }

    fn poll_fetch(&mut self) {
        let Some(fetch) = &mut self.fetch else { return };
        let closed = fetch.from.pipe.writers.load(Ordering::Acquire) == 0;
        let (piece, _) = fetch.from.pipe.take(clipboard::MOST + 1 - fetch.data.len(), false);
        if !piece.is_empty() {
            task::wake(key(&*fetch.from.pipe));
        }
        if fetch.data.try_reserve(piece.len()).is_err() {
            self.fetch = None;
            return;
        }
        fetch.data.extend_from_slice(&piece);
        let full = fetch.data.len() > clipboard::MOST;
        if full || closed && piece.is_empty() {
            let (data, asked) = (core::mem::take(&mut fetch.data), fetch.generation);
            self.fetch = None;
            // the selection stays the client's, with all its types; the clipboard now has the same text
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some(generation) = clipboard::set_if(asked, text) {
                self.seen = generation;
            }
        } else if cpu::ticks() > fetch.until {
            self.fetch = None;
        }
    }

    fn poll_feeds(&mut self) {
        self.feeds.retain_mut(|feed| {
            let pipe = feed.into.pipe.clone();
            if pipe.readers.load(Ordering::Acquire) == 0 || cpu::ticks() > feed.until {
                return false;
            }
            let put = pipe.put_stream(&feed.text.as_bytes()[feed.sent..]);
            if put > 0 {
                task::wake(key(&*pipe));
                (feed.sent, feed.until) = (feed.sent + put, cpu::ticks() + PATIENCE);
            }
            feed.sent < feed.text.len()
        });
    }
}

impl Server {
    /// One round of the clipboard: what is on its way, and a change from outside the clients.
    pub(super) fn serve_clipboard(&mut self) {
        self.clipboard.poll_fetch();
        self.clipboard.poll_feeds();
        let generation = clipboard::generation();
        if generation != self.clipboard.seen {
            // set from outside the clients: what is on its way in is old
            self.clipboard.fetch = None;
        } else if !self.clipboard.lost || self.clipboard.fetch.is_some() {
            return;
        }
        (self.clipboard.seen, self.clipboard.lost) = (generation, false);
        if clipboard::get().is_none() {
            self.clipboard.feeds.clear(); // emptied, perhaps by a logout: nothing of it goes on
        }
        self.cancel_source(None);
        self.clipboard.selection = None;
        if let Some(text) = clipboard::get() {
            let types = TEXT.iter().map(|&t| String::from(t)).collect();
            self.clipboard.next(Owner::System(text), types);
        }
        self.offer_to_focused();
    }

    pub(super) fn offer_to_focused(&mut self) {
        let offer = self.clipboard.offer();
        if let Some(client) = self.clients.iter_mut().find(|c| c.conn.focus.is_some()) {
            client.conn.offer(offer);
        }
    }

    pub(super) fn offer_to(&mut self, id: u64) {
        let offer = self.clipboard.offer();
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == id) {
            client.conn.offer(offer);
        }
    }

    /// Tells the selection's source that it is no longer the selection, unless it is `but`.
    fn cancel_source(&mut self, but: Option<(u64, u32)>) {
        if let Some(old) = self.clipboard.source().filter(|&old| Some(old) != but)
            && let Some(conn) = self.client(old.0)
        {
            conn.send(Event::new(old.1, 2));
        }
    }

    /// Only the client with the keyboard sets the selection.
    pub(super) fn select(&mut self, id: u64, source: Option<u32>) {
        let Some(conn) = self.client(id) else { return };
        if conn.focus.is_none() {
            if let Some(source) = source {
                conn.send(Event::new(source, 2));
            }
            return;
        }
        let types = source.and_then(|id| match conn.objects.get(&id) {
            Some(Object::DataSource(s)) => Some(s.types.clone()),
            _ => None,
        });
        self.cancel_source(source.map(|s| (id, s)));
        self.clipboard.fetch = None;
        // what was set elsewhere before is older than this
        self.clipboard.seen = clipboard::generation();
        let (Some(source), Some(types)) = (source, types) else {
            // the clipboard was cleared by whoever may
            self.clipboard.selection = None;
            self.clipboard.seen = clipboard::set(String::new());
            self.offer_to(id);
            return;
        };
        let text = TEXT.iter().find(|&&t| types.iter().any(|have| have == t)).copied();
        self.clipboard.next(Owner::Client { client: id, source }, types);
        if let Some(mime) = text {
            self.fetch_text(id, source, mime);
        }
        self.offer_to(id);
    }

    /// Asks a source for its text.
    fn fetch_text(&mut self, id: u64, source: u32, mime: &str) {
        let pipe = Pipe::of_type(false);
        let (from, into) = (PipeEnd::new(&pipe, false), OpenFile::of_pipe(PipeEnd::new(&pipe, true)));
        let Some(conn) = self.client(id) else { return };
        if conn.send_with(Event::new(source, 1).string(mime), into, conn::WAITING / 2) {
            let (until, generation) = (cpu::ticks() + PATIENCE, self.clipboard.seen);
            self.clipboard.fetch = Some(Fetch { from, data: Vec::new(), until, generation });
        }
    }

    pub(super) fn source_gone(&mut self, id: u64, source: u32) {
        if self.clipboard.source() == Some((id, source)) {
            self.forget_selection();
        }
    }

    /// The selection is gone with its source; the text the clipboard has stays.
    pub(super) fn forget_selection(&mut self) {
        // offered again as the server's own, once what the source still sends is in
        (self.clipboard.selection, self.clipboard.lost) = (None, true);
    }

    /// True if the selection's client is gone.
    pub(super) fn owner_gone(&self) -> bool {
        self.clipboard.source().is_some_and(|(client, _)| !self.clients.iter().any(|c| c.id == client))
    }

    /// `wl_data_offer.receive` of the selection.
    pub(super) fn receive(&mut self, serial: u64, mime: String, into: OpenFile) {
        // dropping the pipe end says end of data
        let Some(s) = self.clipboard.selection.as_ref().filter(|s| s.serial == serial && s.types.contains(&mime))
        else {
            return;
        };
        match &s.owner {
            &Owner::Client { client, source } => {
                if let Some(conn) = self.client(client) {
                    // another client's doing: what does not fit is dropped, and the source stays
                    conn.send_with(Event::new(source, 1).string(&mime), into, conn::WAITING / 2);
                }
            }
            Owner::System(text) => {
                let text = text.clone();
                if let Some(into) = into.pipe.filter(|_| self.clipboard.feeds.len() < FEEDS) {
                    self.clipboard.feeds.push(Feed { into, text, sent: 0, until: cpu::ticks() + PATIENCE });
                }
            }
        }
    }
}

impl Conn {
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
