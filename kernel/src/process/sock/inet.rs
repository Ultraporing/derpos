//! TCP and UDP sockets of a program, IPv4 and IPv6: what a socket is and `bind`. The network is IPv4; the kernel
//! stack has 8 TCP connections in all, so a run holds a few at most. A socket meant for this machine only (127.0.0.1,
//! ::1, or IPv6 alone) lives in the run's loopback (loopback.rs) and is never opened to the network; with `--listen`
//! its TCP port there is also found by the other runs of the same console's session.

use super::*;
use crate::net;
use addr::Addr;
use loopback::{Local, Table};
use pipe::PipeEnd;

/// Internet sockets one run may hold at a time.
const PER_RUN: usize = 16;
/// Of those, open TCP connections (the rest of the stack's 8 stay for the kernel and other programs).
pub(super) const TCP_PER_RUN: usize = 4;

/// How many sockets and connections a run holds.
#[derive(Default)]
pub(in super::super) struct Count {
    sockets: AtomicUsize,
    pub(super) connections: AtomicUsize,
    /// The program was started with `--listen`: the network may reach it.
    pub(in super::super) listen: AtomicBool,
    /// The refusal without it was said.
    pub(super) refused: AtomicBool,
}

#[derive(Clone)]
pub(super) struct State {
    pub(super) tcp: Option<net::Socket>,
    /// The port on the network (datagrams), or the one `bind` chose for a connection or a listener.
    pub(super) port: u16,
    /// The bound address.
    pub(super) ip: [u8; 16],
    pub(super) peer: Option<Addr>,
    pub(super) read_off: bool,
    pub(super) write_off: bool,
    /// The port of `listen` on the network (net/listen.rs).
    pub(super) listener: Option<u32>,
    /// The port in the run's loopback.
    pub(super) local: Option<Arc<Local>>,
    /// Bound to this machine only: nothing comes from the network and nothing goes there.
    pub(super) local_only: bool,
    /// Ticks a blocking receive waits (SO_RCVTIMEO); 0: no limit.
    pub(super) timeout: u64,
    /// The destination of a `connect` over the network that is not over yet.
    pub(super) connecting: Option<Addr>,
    /// What a `connect` that did not wait failed with (SO_ERROR), 0: nothing.
    pub(super) error: i64,
    /// `bind` was called.
    pub(super) bound: bool,
}

pub(in super::super) struct Inet {
    pub(super) udp: bool,
    pub(super) v6: bool,
    /// IPV6_V6ONLY.
    pub(super) v6only: AtomicBool,
    pub(super) nonblock: AtomicBool,
    pub(super) state: Lock<State>,
    /// One sender at a time: the stack numbers the bytes of a connection as they are sent.
    pub(super) sending: AtomicBool,
    pub(super) count: Arc<Count>,
    /// The end of the loopback connection this socket became, for the copies of its descriptor (dup, fork) that
    /// still name the socket; `joined` says there is one.
    stream: Lock<Option<PipeEnd>>,
    joined: AtomicBool,
}

impl Drop for Inet {
    fn drop(&mut self) {
        self.count.close();
        let state = self.state.lock().clone();
        if let Some(tcp) = state.tcp {
            net::tcp_abandon(tcp);
            self.count.connections.fetch_sub(1, Ordering::AcqRel);
        }
        if let Some(listener) = state.listener {
            net::tcp_unlisten(listener);
        }
        if self.udp && state.port != 0 {
            net::udp_release(state.port);
        }
    }
}

impl Count {
    /// Takes one of the run's places for an internet socket; false if none is free.
    pub(super) fn open(&self) -> bool {
        let free = self.sockets.fetch_add(1, Ordering::AcqRel) < PER_RUN;
        if !free {
            self.close();
        }
        free
    }

    pub(super) fn close(&self) {
        self.sockets.fetch_sub(1, Ordering::AcqRel);
    }
}

/// May `bind` use this port for the network? No program passes itself off as a name or address server.
fn network_port(port: u16) -> Result<(), i64> {
    if port != 0 && port < 1024 {
        return Err(EACCES);
    }
    if net::guest_port(port) {
        return Err(EADDRINUSE); // a guest's translator has these
    }
    Ok(())
}

impl Inet {
    pub(super) fn new(udp: bool, v6: bool, nonblock: bool, count: &Arc<Count>) -> Result<Inet, i64> {
        if !count.open() {
            return Err(EMFILE);
        }
        Ok(Inet {
            udp,
            v6,
            v6only: AtomicBool::new(false),
            nonblock: AtomicBool::new(nonblock),
            state: Lock::new(State {
                tcp: None,
                port: 0,
                ip: if v6 { [0; 16] } else { Addr::v4_of([0; 4], 0).ip },
                peer: None,
                read_off: false,
                write_off: false,
                listener: None,
                local: None,
                local_only: false,
                timeout: 0,
                connecting: None,
                error: 0,
                bound: false,
            }),
            sending: AtomicBool::new(false),
            count: count.clone(),
            stream: Lock::new(None),
            joined: AtomicBool::new(false),
        })
    }

    /// From here on the socket is the loopback connection `end`.
    pub(super) fn join(&self, end: PipeEnd) {
        *self.stream.lock() = Some(end);
        self.joined.store(true, Ordering::Release);
    }

    pub(super) fn stream(&self) -> Option<PipeEnd> {
        if !self.joined.load(Ordering::Acquire) {
            return None;
        }
        self.stream.lock().clone()
    }

    /// Looks how a `connect` that did not wait is doing.
    pub(super) fn settle(&self) {
        let mut state = self.state.lock();
        let (Some(to), Some(tcp)) = (state.connecting, state.tcp) else { return };
        let error = match net::tcp_connect_poll(tcp) {
            net::Connecting::Pending => return,
            net::Connecting::Open => {
                (state.connecting, state.peer) = (None, Some(to));
                return;
            }
            net::Connecting::Refused => ECONNREFUSED,
            net::Connecting::TimedOut => ETIMEDOUT,
        };
        (state.connecting, state.tcp, state.error) = (None, None, error);
        self.count.connections.fetch_sub(1, Ordering::AcqRel);
    }

    /// The error of a failed `connect`, which is taken (SO_ERROR).
    pub(super) fn take_error(&self) -> i64 {
        self.settle();
        core::mem::take(&mut self.state.lock().error)
    }

    /// The address `getsockname` gives.
    pub(super) fn name(&self) -> Addr {
        let state = self.state.lock();
        let port = match state.port {
            0 => state.local.as_ref().map_or(0, |l| l.port),
            port => port,
        };
        Addr { ip: state.ip, port }
    }

    pub(super) fn peer(&self) -> Option<Addr> {
        self.settle();
        self.state.lock().peer
    }

    pub(super) fn set_timeout(&self, ticks: u64) {
        self.state.lock().timeout = ticks;
    }

    /// The network port of a datagram socket, chosen at its first use.
    pub(super) fn network_local_port(&self) -> u16 {
        let mut state = self.state.lock();
        if state.port == 0 {
            state.port = net::udp_claim_any();
        }
        state.port
    }

    /// The run's loopback port of a datagram socket, taken at its first use: its network port if that is free.
    pub(super) fn loop_port(&self, table: &Table) -> Result<Arc<Local>, i64> {
        let mut state = self.state.lock();
        if let Some(local) = &state.local {
            return Ok(local.clone());
        }
        let (v4, v6) = (!self.v6 || !self.v6only.load(Ordering::Acquire), self.v6);
        let local =
            table.claim(true, v4, v6, state.port, self.v6).or_else(|_| table.claim(true, v4, v6, 0, self.v6))?;
        state.local = Some(local.clone());
        Ok(local)
    }

    /// Is `addr` one that only the run's loopback serves?
    fn only_here(&self, addr: Addr) -> bool {
        addr.is_loopback() || addr.v4().is_none() && addr.is_any() && self.v6only.load(Ordering::Acquire)
    }

    /// Would this `bind` let datagrams in from anyone, without the run being allowed to?
    pub(super) fn unasked(&self, raw: &[u8]) -> bool {
        self.udp
            && !self.count.listen.load(Ordering::Acquire)
            && Addr::parse(raw, self.v6).is_ok_and(|a| a.port >= 1024 && !self.only_here(a))
    }

    pub(super) fn bind(&self, raw: &[u8], table: &Table) -> i64 {
        let addr = match Addr::parse(raw, self.v6) {
            Ok(a) => a,
            Err(e) => return e,
        };
        let v6only = self.v6 && self.v6only.load(Ordering::Acquire);
        if v6only && addr.v4().is_some() {
            return EINVAL;
        }
        let mut state = self.state.lock();
        if state.port != 0 || state.tcp.is_some() || state.local.is_some() {
            return EINVAL;
        }
        if self.only_here(addr) {
            let v4 = addr.v4().is_some();
            match table.claim(self.udp, v4, !v4, addr.port, self.v6) {
                Ok(local) => {
                    (state.local, state.local_only, state.ip, state.bound) = (Some(local), true, addr.ip, true)
                }
                Err(e) => return e,
            }
            return 0;
        }
        // every address, or this machine's own one
        if !addr.is_any() && (addr.v4().is_none() || addr.v4() != net::own_ip()) {
            return EADDRNOTAVAIL;
        }
        if let Err(e) = network_port(addr.port) {
            return e;
        }
        state.bound = true;
        state.ip = addr.ip;
        if !self.udp {
            state.port = addr.port; // `listen` takes it
            return 0;
        }
        let port = match addr.port {
            0 => net::udp_claim_any(),
            p if net::udp_claim(p) => p,
            _ => return EADDRINUSE, // another socket's datagrams are not to be taken
        };
        // also reached over loopback; `::` takes both families
        if addr.is_any() {
            match table.claim(true, true, addr.v4().is_none(), port, self.v6) {
                Ok(local) => state.local = Some(local),
                Err(e) => {
                    net::udp_release(port);
                    return e;
                }
            }
        }
        state.port = port;
        0
    }

    pub(super) fn shutdown(&self, how: u64) -> i64 {
        let mut state = self.state.lock();
        if state.peer.is_none() {
            return ENOTCONN;
        }
        state.read_off |= how != 1;
        let close = how != 0 && !state.write_off;
        state.write_off |= how != 0;
        let tcp = state.tcp;
        drop(state);
        if let (true, Some(tcp)) = (close, tcp) {
            net::tcp_shutdown(tcp);
        }
        0
    }

    /// The network peer a datagram socket is connected to, as the stack names it.
    fn network_filter(state: &State) -> Option<(net::Ip, u16)> {
        state.peer.and_then(|p| Some((p.v4()?, p.port)))
    }

    /// Bytes a read would get at once.
    pub(super) fn waiting(&self) -> usize {
        let state = self.state.lock().clone();
        if self.udp {
            if let Some(n) = state.local.as_ref().and_then(|l| l.waiting_bytes(state.peer)) {
                return n;
            }
            if state.port == 0 {
                return 0;
            }
            return net::udp_take(state.port, Self::network_filter(&state), true).map_or(0, |d| d.2.len());
        }
        state.tcp.map_or(0, |tcp| net::tcp_status(tcp).0)
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        const IN: i16 = 1;
        const OUT: i16 = 4;
        const ERROR: i16 = 8;
        const HANGUP: i16 = 0x10;
        self.settle();
        let state = self.state.lock().clone();
        if self.udp {
            let arrived = state.local.as_ref().is_some_and(|l| l.waiting_bytes(state.peer).is_some())
                || state.port != 0 && net::udp_take(state.port, Self::network_filter(&state), true).is_some();
            return events & (OUT | if arrived { IN } else { 0 });
        }
        let listening = state.local.as_ref().is_some_and(|l| l.listening());
        if listening || state.listener.is_some() {
            let here = state.local.as_ref().is_some_and(|l| l.has_connection());
            // not while the run holds all the connections it may: `accept` could not take one
            let room = self.count.connections.load(Ordering::Acquire) < TCP_PER_RUN;
            let there = state.listener.is_some_and(|l| room && net::tcp_waiting(l).0);
            return events & if here || there { IN } else { 0 };
        }
        if state.connecting.is_some() {
            return 0;
        }
        let failed = if state.error != 0 { ERROR } else { 0 };
        let Some(tcp) = state.tcp else { return HANGUP | failed | (events & OUT) };
        let (waiting, over, _) = net::tcp_status(tcp);
        let readable = waiting > 0 || over || state.read_off;
        let writable = if net::tcp_room(tcp) { OUT } else { 0 };
        events & (writable | if readable { IN } else { 0 })
    }

    pub(super) fn activity(&self) -> u64 {
        self.settle();
        let state = self.state.lock().clone();
        let here = state.local.as_ref().map_or(0, |l| l.arrivals());
        if let Some(listener) = state.listener {
            return here + net::tcp_waiting(listener).1;
        }
        match state.tcp {
            Some(tcp) => net::tcp_status(tcp).2 as u64,
            None if self.udp && state.port != 0 => {
                self.waiting(); // takes in what the card has
                here + net::udp_arrivals(state.port)
            }
            None => here,
        }
    }
}
