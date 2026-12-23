//! TCP and UDP sockets of a program. The kernel stack has 8 TCP connections in all, so a run holds a few at most.
//! Addresses that would mean this machine, everybody or a group are refused. A socket is bound to every address of
//! the machine or not at all: one meant for this machine only (127.0.0.1) is never opened to the network.

use super::*;
use crate::net::{self, Ip};

/// Internet sockets one run may hold at a time.
const PER_RUN: usize = 16;
/// Of those, open TCP connections (the rest of the stack's 8 stay for the kernel and other programs).
const TCP_PER_RUN: usize = 4;
/// The largest datagram: one Ethernet frame, nothing is put together from pieces.
const DATAGRAM: usize = 1472;

/// How many sockets and connections a run holds.
#[derive(Default)]
pub(in super::super) struct Count {
    sockets: AtomicUsize,
    connections: AtomicUsize,
    /// The program was started with `--listen`: the network may reach it.
    pub(in super::super) listen: AtomicBool,
    /// The refusal without it was said.
    refused: AtomicBool,
}

#[derive(Clone, Copy, Default)]
struct State {
    tcp: Option<net::Socket>,
    port: u16,
    peer: Option<(Ip, u16)>,
    read_off: bool,
    write_off: bool,
    /// The port of `listen` (net/listen.rs).
    listener: Option<u32>,
    /// Ticks a blocking receive waits (SO_RCVTIMEO); 0: no limit.
    timeout: u64,
}

pub(in super::super) struct Inet {
    udp: bool,
    pub(super) nonblock: AtomicBool,
    state: Lock<State>,
    /// One sender at a time: the stack numbers the bytes of a connection as they are sent.
    sending: AtomicBool,
    count: Arc<Count>,
}

impl Drop for Inet {
    fn drop(&mut self) {
        self.count.sockets.fetch_sub(1, Ordering::AcqRel);
        let state = *self.state.lock();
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

/// `struct sockaddr_in`.
pub(super) fn address_of(ip: Ip, port: u16) -> [u8; 16] {
    let mut raw = [0u8; 16];
    raw[0] = AF_INET as u8;
    raw[2..4].copy_from_slice(&port.to_be_bytes());
    raw[4..8].copy_from_slice(&ip);
    raw
}

fn parse(raw: &[u8]) -> Result<(Ip, u16), i64> {
    if raw.len() < 8 {
        return Err(EINVAL);
    }
    if raw[..2] != (AF_INET as u16).to_le_bytes() {
        return Err(EAFNOSUPPORT);
    }
    Ok(([raw[4], raw[5], raw[6], raw[7]], u16::from_be_bytes([raw[2], raw[3]])))
}

/// Another machine, one at a time: not this one (no loopback), no broadcast or group.
fn reachable((ip, port): (Ip, u16)) -> Result<(), i64> {
    match ip[0] {
        127 => Err(ECONNREFUSED),
        0 | 224.. => Err(ENETUNREACH),
        _ if port == 0 => Err(ECONNREFUSED),
        _ => Ok(()),
    }
}

impl Inet {
    pub(super) fn new(udp: bool, nonblock: bool, count: &Arc<Count>) -> Result<Inet, i64> {
        if count.sockets.fetch_add(1, Ordering::AcqRel) >= PER_RUN {
            count.sockets.fetch_sub(1, Ordering::AcqRel);
            return Err(EMFILE);
        }
        Ok(Inet {
            udp,
            nonblock: AtomicBool::new(nonblock),
            state: Lock::default(),
            sending: AtomicBool::new(false),
            count: count.clone(),
        })
    }

    pub(super) fn is_datagram(&self) -> bool {
        self.udp
    }

    pub(super) fn peer(&self) -> Option<(Ip, u16)> {
        self.state.lock().peer
    }

    pub(super) fn port(&self) -> u16 {
        self.state.lock().port
    }

    pub(super) fn set_timeout(&self, ticks: u64) {
        self.state.lock().timeout = ticks;
    }

    /// The local port of a datagram socket, chosen at its first use.
    fn local_port(&self) -> u16 {
        let mut state = self.state.lock();
        if state.port == 0 {
            state.port = net::udp_claim_any();
        }
        state.port
    }

    /// Would this `bind` let datagrams in from anyone, without the run being allowed to?
    pub(super) fn unasked(&self, raw: &[u8]) -> bool {
        self.udp && !self.count.listen.load(Ordering::Acquire) && parse(raw).is_ok_and(|(_, port)| port >= 1024)
    }

    pub(super) fn bind(&self, raw: &[u8]) -> i64 {
        let (ip, port) = match parse(raw) {
            Ok(a) => a,
            Err(e) => return e,
        };
        if ip != [0; 4] && Some(ip) != net::own_ip() {
            return EADDRNOTAVAIL; // there is no loopback: such a socket would be open to the network instead
        }
        // no program passes itself off as a name or address server
        if port != 0 && port < 1024 {
            return EACCES;
        }
        if net::guest_port(port) {
            return EADDRINUSE; // a guest's translator has these
        }
        let mut state = self.state.lock();
        if state.port != 0 || state.tcp.is_some() {
            return EINVAL;
        }
        if !self.udp {
            state.port = port; // `listen` takes it
        }
        if self.udp {
            if port == 0 {
                state.port = net::udp_claim_any();
            } else if net::udp_claim(port) {
                state.port = port;
            } else {
                return EADDRINUSE; // another socket's datagrams are not to be taken
            }
        }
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

    /// Bytes a read would get at once.
    pub(super) fn waiting(&self) -> usize {
        let state = *self.state.lock();
        match (self.udp, state.tcp) {
            (true, _) if state.port != 0 => net::udp_take(state.port, state.peer, true).map_or(0, |d| d.2.len()),
            (false, Some(tcp)) => net::tcp_status(tcp).0,
            _ => 0,
        }
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        const IN: i16 = 1;
        const OUT: i16 = 4;
        const HANGUP: i16 = 0x10;
        let state = *self.state.lock();
        if self.udp {
            let arrived = state.port != 0 && net::udp_take(state.port, state.peer, true).is_some();
            return events & (OUT | if arrived { IN } else { 0 });
        }
        if let Some(listener) = state.listener {
            // not while the run holds all the connections it may: `accept` could not take one
            let room = self.count.connections.load(Ordering::Acquire) < TCP_PER_RUN;
            return events & if room && net::tcp_waiting(listener).0 { IN } else { 0 };
        }
        let Some(tcp) = state.tcp else { return HANGUP | (events & OUT) };
        let (waiting, over, _) = net::tcp_status(tcp);
        let readable = waiting > 0 || over || state.read_off;
        events & (OUT | if readable { IN } else { 0 })
    }

    pub(super) fn activity(&self) -> u64 {
        let state = *self.state.lock();
        if let Some(listener) = state.listener {
            return net::tcp_waiting(listener).1;
        }
        match state.tcp {
            Some(tcp) => net::tcp_status(tcp).2 as u64,
            None => {
                self.waiting(); // takes in what the card has
                net::udp_arrivals(state.port)
            }
        }
    }
}

impl Process {
    /// Sends the FIN of sockets that were just closed. A socket may be dropped where the network must not be used
    /// (interrupts off), so this is called where it may.
    pub(in super::super) fn reap_sockets(&mut self) {
        if net::reap_pending() {
            self.unlocked(net::reap);
        }
    }

    /// Runs `call`, which may wait for the network, without the process lock.
    fn unlocked<T>(&mut self, call: impl FnOnce() -> T) -> T {
        self.own.unlock();
        let result = call();
        self.own.lock();
        result
    }

    pub(super) fn inet_connect(&mut self, sock: &Inet, raw: &[u8]) -> i64 {
        // AF_UNSPEC dissolves the association of a datagram socket
        if sock.udp && raw.starts_with(&[0, 0]) {
            sock.state.lock().peer = None;
            return 0;
        }
        let to = match parse(raw).and_then(|to| reachable(to).map(|()| to)) {
            Ok(to) => to,
            Err(e) => return e,
        };
        if sock.udp {
            sock.local_port();
            sock.state.lock().peer = Some(to);
            return 0;
        }
        let state = *sock.state.lock();
        if state.tcp.is_some() || state.listener.is_some() {
            return EISCONN;
        }
        if sock.count.connections.fetch_add(1, Ordering::AcqRel) >= TCP_PER_RUN {
            sock.count.connections.fetch_sub(1, Ordering::AcqRel);
            return EAGAIN;
        }
        let result = self.unlocked(|| {
            net::reap();
            net::tcp_connect_from(to.0, to.1, state.port)
        });
        let error = match result {
            Ok(tcp) => {
                let mut state = sock.state.lock();
                if state.tcp.is_none() {
                    (state.tcp, state.peer) = (Some(tcp), Some(to));
                    return 0;
                }
                net::tcp_abandon(tcp); // another thread was faster
                EISCONN
            }
            Err("connection refused") => ECONNREFUSED,
            Err("no answer from the server") => ETIMEDOUT,
            Err("too many connections") => EAGAIN,
            Err("address in use") => EADDRINUSE,
            Err(_) => ENETUNREACH,
        };
        sock.count.connections.fetch_sub(1, Ordering::AcqRel);
        error
    }

    /// Sends `data` (to `to` for a datagram socket without a fixed peer).
    pub(super) fn inet_send(&mut self, sock: &Inet, data: &[u8], to: Option<&[u8]>, flags: u64) -> i64 {
        let state = *sock.state.lock();
        if state.write_off {
            return self.broken_pipe(flags);
        }
        if !sock.udp {
            let Some(tcp) = state.tcp else { return ENOTCONN };
            if data.is_empty() {
                return 0;
            }
            while sock.sending.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                if self.interrupted() {
                    return EINTR;
                }
                self.sleep_unlocked(key(&sock.sending));
            }
            let sent = self.unlocked(|| net::tcp_send(tcp, data));
            sock.sending.store(false, Ordering::Release);
            return match sent {
                Ok(()) => data.len() as i64,
                Err("connection lost" | "not connected") => self.broken_pipe(flags),
                Err(_) => ETIMEDOUT,
            };
        }
        let to = match to {
            Some(raw) => match parse(raw).and_then(|to| reachable(to).map(|()| to)) {
                Ok(to) => to,
                Err(e) => return e,
            },
            None => match state.peer {
                Some(peer) => peer,
                None => return EDESTADDRREQ,
            },
        };
        if data.len() > DATAGRAM {
            return EMSGSIZE;
        }
        let port = sock.local_port();
        match self.unlocked(|| net::udp_send(to.0, port, to.1, data)) {
            Ok(()) => data.len() as i64,
            Err(_) => ENETUNREACH,
        }
    }

    /// Refuses to be reached from the network, and says once how to allow it.
    pub(super) fn refuse_inbound(&mut self) -> i64 {
        if !self.shared.inet.refused.swap(true, Ordering::AcqRel) {
            let text = "refused: this program wants to be reached from the network; to allow that, start it with \
                        `linux --listen` or `run --listen`\n";
            console::print_for(self.output_terminal, text);
        }
        EACCES
    }

    /// `listen`: the port is open to the network from here on, until the socket's last descriptor is closed.
    pub(super) fn inet_listen(&mut self, sock: &Inet, backlog: u64) -> i64 {
        if sock.udp {
            return EOPNOTSUPP;
        }
        if !self.shared.inet.listen.load(Ordering::Acquire) {
            return self.refuse_inbound();
        }
        if net::own_ip().is_none() {
            return ENETUNREACH;
        }
        let mut state = sock.state.lock();
        if state.listener.is_some() {
            return 0;
        }
        if state.tcp.is_some() {
            return EINVAL;
        }
        let port = match state.port {
            0 => net::ephemeral_port(),
            port => port,
        };
        let Some(listener) = net::tcp_listen(port, backlog.min(64) as usize) else { return EADDRINUSE };
        (state.port, state.listener) = (port, Some(listener));
        0
    }

    /// The next connection of a listening socket, as a new socket, and who it is from.
    pub(super) fn inet_accept(&mut self, sock: &Inet, nonblock: bool) -> Result<(Inet, (Ip, u16)), i64> {
        let start = cpu::ticks();
        loop {
            let state = *sock.state.lock();
            let Some(listener) = state.listener else { return Err(EINVAL) };
            if sock.count.connections.fetch_add(1, Ordering::AcqRel) < TCP_PER_RUN {
                if let Some(accepted) = net::tcp_accept(listener) {
                    let made = Inet::new(false, nonblock, &sock.count);
                    let new = match made {
                        Ok(new) => new,
                        Err(e) => {
                            net::tcp_abandon(accepted.socket);
                            sock.count.connections.fetch_sub(1, Ordering::AcqRel);
                            return Err(e);
                        }
                    };
                    let mut fresh = new.state.lock();
                    (fresh.tcp, fresh.peer, fresh.port) = (Some(accepted.socket), Some(accepted.peer), state.port);
                    drop(fresh);
                    return Ok((new, accepted.peer));
                }
            }
            sock.count.connections.fetch_sub(1, Ordering::AcqRel);
            let late = state.timeout != 0 && cpu::ticks() >= start + state.timeout;
            if sock.nonblock.load(Ordering::Acquire) || late {
                return Err(EAGAIN);
            }
            if self.interrupted() {
                return Err(EINTR);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    fn broken_pipe(&mut self, flags: u64) -> i64 {
        if flags & MSG_NOSIGNAL == 0 {
            self.send_signal(self.id as i64, 13); // SIGPIPE
        }
        EPIPE
    }

    /// Waits for data of at most `max` bytes: the bytes, the sender of a datagram and the datagram's full length.
    pub(super) fn inet_receive(
        &mut self,
        sock: &Inet,
        max: usize,
        flags: u64,
    ) -> Result<(Vec<u8>, Option<(Ip, u16)>, usize), i64> {
        let keep = flags & MSG_PEEK != 0;
        let wait = flags & MSG_DONTWAIT == 0 && !sock.nonblock.load(Ordering::Acquire);
        let start = cpu::ticks();
        let mut got = Vec::new();
        loop {
            let state = *sock.state.lock();
            if sock.udp {
                let port = sock.local_port();
                if let Some((ip, from, mut data)) = net::udp_take(port, state.peer, keep) {
                    let whole = data.len();
                    data.truncate(max);
                    return Ok((data, Some((ip, from)), whole));
                }
                if state.read_off {
                    return Ok((got, None, 0));
                }
            } else {
                let Some(tcp) = state.tcp else { return Err(ENOTCONN) };
                if max == 0 || state.read_off {
                    return Ok((got, None, 0));
                }
                match net::tcp_take(tcp, max - got.len(), keep) {
                    net::Taken::Data(data) => {
                        got.extend_from_slice(&data);
                        if flags & MSG_WAITALL == 0 || keep || got.len() >= max {
                            let n = got.len();
                            return Ok((got, None, n));
                        }
                        continue;
                    }
                    net::Taken::End => {
                        let n = got.len();
                        return Ok((got, None, n));
                    }
                    net::Taken::Lost if got.is_empty() => return Err(ECONNRESET),
                    net::Taken::Lost => {
                        let n = got.len();
                        return Ok((got, None, n));
                    }
                    net::Taken::Nothing => {}
                }
            }
            let late = state.timeout != 0 && cpu::ticks() >= start + state.timeout;
            if !wait || late || self.interrupted() {
                if !got.is_empty() {
                    let n = got.len();
                    return Ok((got, None, n));
                }
                return Err(if self.interrupted() { EINTR } else { EAGAIN });
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}
