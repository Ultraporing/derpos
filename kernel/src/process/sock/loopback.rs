//! Loopback (127.0.0.0/8 and ::1). Nothing here touches the network stack or a card, so nothing outside the machine can
//! reach it. A port belongs to one run (the program and the processes it forks); the TCP ports of a run started with
//! `--listen` are also reached by the other programs of the same console's session. A TCP connection is a pair of
//! pipes, as for named Unix sockets (it passes no descriptors); a datagram is queued at the socket that has the port.
//! All queues are bounded.

use super::*;
use addr::{Addr, Names};
use alloc::collections::VecDeque;
use core::sync::atomic::AtomicU8;
use pipe::{Pipe, PipeEnd};

/// Connections that wait to be accepted, per listener.
const BACKLOG: u64 = 16;
/// Datagrams that wait at one socket; more are dropped, as a full buffer drops them elsewhere.
const DATAGRAMS: usize = 16;
/// The largest datagram.
pub(super) const DATAGRAM: usize = 16 << 10;

/// A port of the run's loopback, held by one socket (it is free again once the socket is gone).
pub(super) struct Local {
    pub(super) port: u16,
    /// The family of the socket that has it.
    v6: bool,
    /// Some once `listen` was called: the server ends that wait, and how many may.
    waiting: Lock<Option<(VecDeque<PipeEnd>, usize)>>,
    datagrams: Lock<VecDeque<(Addr, Vec<u8>)>>,
    /// Connections and datagrams that ever came, for edge triggered epolls.
    arrived: AtomicU64,
}

impl Local {
    pub(super) fn listening(&self) -> bool {
        self.waiting.lock().is_some()
    }

    pub(super) fn listen(&self, backlog: u64) {
        let limit = backlog.clamp(1, BACKLOG) as usize;
        let mut waiting = self.waiting.lock();
        match waiting.as_mut() {
            Some(w) => w.1 = limit,
            None => *waiting = Some((VecDeque::new(), limit)),
        }
    }

    pub(super) fn accept(&self) -> Option<PipeEnd> {
        self.waiting.lock().as_mut()?.0.pop_front()
    }

    pub(super) fn has_connection(&self) -> bool {
        self.waiting.lock().as_ref().is_some_and(|w| !w.0.is_empty())
    }

    pub(super) fn arrivals(&self) -> u64 {
        self.arrived.load(Ordering::Acquire)
    }

    /// The oldest datagram, only of `from` if given; `keep` leaves it there.
    pub(super) fn take(&self, from: Option<Addr>, keep: bool) -> Option<(Addr, Vec<u8>)> {
        let mut queue = self.datagrams.lock();
        let at = queue.iter().position(|d| from.is_none_or(|f| f == d.0))?;
        if keep { queue.get(at).cloned() } else { queue.remove(at) }
    }

    /// The length of the datagram `take` would give.
    pub(super) fn waiting_bytes(&self, from: Option<Addr>) -> Option<usize> {
        self.datagrams.lock().iter().find(|d| from.is_none_or(|f| f == d.0)).map(|d| d.1.len())
    }

    pub(super) fn deliver(&self, from: Addr, data: &[u8]) {
        let mut queue = self.datagrams.lock();
        if queue.len() < DATAGRAMS {
            queue.push_back((from, data.to_vec()));
            self.arrived.fetch_add(1, Ordering::AcqRel);
        }
    }
}

struct Entry {
    /// The session of the run that has it, for the shared ports.
    session: u8,
    udp: bool,
    /// The families under which it is found.
    v4: bool,
    v6: bool,
    port: u16,
    local: Weak<Local>,
}

impl Entry {
    fn serves(&self, udp: bool, v4: bool, v6: bool, port: u16) -> bool {
        self.udp == udp && self.port == port && (self.v4 && v4 || self.v6 && v6)
    }
}

/// The TCP ports of runs started with `--listen`, for the other runs of their session.
static SHARED: Lock<Vec<Entry>> = Lock::new(Vec::new());

/// The ports of one run. An entry lives as long as its socket.
#[derive(Default)]
pub(in super::super) struct Table {
    own: Lock<Vec<Entry>>,
    /// The console whose session started the run (`console::home`), and whether its TCP ports are shared.
    session: AtomicU8,
    shares: AtomicBool,
}

impl Table {
    /// Before the program starts.
    pub(in super::super) fn join(&self, session: u8, shares: bool) {
        self.session.store(session, Ordering::Release);
        self.shares.store(shares, Ordering::Release);
    }

    /// Takes `port` (0: a free one) for a socket of family `own_v6`, found under the families `v4` and `v6`.
    pub(super) fn claim(&self, udp: bool, v4: bool, v6: bool, port: u16, own_v6: bool) -> Result<Arc<Local>, i64> {
        let session = self.session.load(Ordering::Acquire);
        let shared = !udp && self.shares.load(Ordering::Acquire);
        let mut entries = if shared { SHARED.lock() } else { self.own.lock() };
        entries.retain(|e| e.local.strong_count() > 0);
        let used = |p: u16, entries: &[Entry]| {
            entries.iter().any(|e| (!shared || e.session == session) && e.serves(udp, v4, v6, p))
        };
        let port = match port {
            // far fewer sockets than ports
            0 => loop {
                let p = crate::net::ephemeral_port();
                if !used(p, &entries) {
                    break p;
                }
            },
            p if used(p, &entries) => return Err(EADDRINUSE),
            p => p,
        };
        let local = Arc::new(Local {
            port,
            v6: own_v6,
            waiting: Lock::default(),
            datagrams: Lock::default(),
            arrived: AtomicU64::new(0),
        });
        entries.push(Entry { session, udp, v4, v6, port, local: Arc::downgrade(&local) });
        Ok(local)
    }

    /// Who has the port a packet to `to` would reach: a socket of this run first.
    pub(super) fn find(&self, udp: bool, to: Addr) -> Option<Arc<Local>> {
        let v4 = to.v4().is_some();
        let session = self.session.load(Ordering::Acquire);
        let first = |entries: &[Entry]| {
            let here = entries.iter().filter(|e| e.session == session && e.serves(udp, v4, !v4, to.port));
            here.filter_map(|e| e.local.upgrade()).next()
        };
        let own = first(&self.own.lock());
        own.or_else(|| first(&SHARED.lock()))
    }
}

impl Process {
    /// Connects `descriptor` to a listener of this run: it becomes a pipe end that knows both addresses.
    pub(super) fn loop_connect(&mut self, descriptor: u64, to: Addr, from_port: u16, v6: bool, nonblock: bool) -> i64 {
        let v4 = to.v4().is_some();
        // 0.0.0.0 and :: as a destination mean this machine
        let to = if to.is_any() { Addr::loopback(v4, to.port) } else { to };
        let from = Addr::loopback(v4, if from_port == 0 { crate::net::ephemeral_port() } else { from_port });
        loop {
            let Some(server) = self.shared.loopback.find(false, to) else { return ECONNREFUSED };
            let made = {
                let mut waiting = server.waiting.lock();
                let Some((queue, limit)) = waiting.as_mut() else { return ECONNREFUSED };
                (queue.len() < *limit).then(|| {
                    let (out, back) = (Pipe::of_type(false), Pipe::of_type(false));
                    let mut near = PipeEnd::build(&back, false, Some(&out));
                    let mut far = PipeEnd::build(&out, false, Some(&back));
                    near.names = Some(Names { v6, local: from, peer: to });
                    far.names = Some(Names { v6: server.v6, local: to, peer: from });
                    near.nonblock.store(nonblock, Ordering::Release);
                    queue.push_back(far);
                    near
                })
            };
            if let Some(near) = made {
                server.arrived.fetch_add(1, Ordering::AcqRel);
                task::wake(key(&*self.shared.events));
                let Some(sock) = self.sock_of(descriptor) else { return EBADF };
                let Sock::Inet(inet) = &*sock else { return EBADF };
                near.timeout.store(inet.state.lock().timeout, Ordering::Release);
                // every copy of the descriptor turns into the connection when it is next looked up
                inet.join(near);
                self.file(descriptor);
                return 0;
            }
            if nonblock {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            drop(server);
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}
