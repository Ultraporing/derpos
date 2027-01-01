//! connect, listen, accept, send and receive of internet sockets: over the network (IPv4 only) or the run's loopback.

use super::*;
use crate::net::{self, Ip};
use addr::Addr;
use inet::{Inet, TCP_PER_RUN};
use pipe::PipeEnd;

/// The largest datagram on the network: one Ethernet frame, nothing is put together from pieces.
const DATAGRAM: usize = 1472;

/// What `accept` took.
pub(super) enum Accepted {
    /// A new socket of the network, and who it is from.
    Network(Inet, Addr),
    /// A connection over loopback.
    Local(PipeEnd),
}

/// Another machine, one at a time: no broadcast or group.
fn reachable(to: Addr) -> Result<(Ip, u16), i64> {
    // IPv6 goes nowhere: the program tries its next address
    let ip = to.v4().ok_or(ENETUNREACH)?;
    match ip[0] {
        0 | 224.. => Err(ENETUNREACH),
        _ if to.port == 0 => Err(ECONNREFUSED),
        _ => Ok((ip, to.port)),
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
    pub(super) fn unlocked<T>(&mut self, call: impl FnOnce() -> T) -> T {
        self.own.unlock();
        let result = call();
        self.own.lock();
        result
    }

    pub(super) fn inet_connect(&mut self, descriptor: u64, sock: &Inet, raw: &[u8]) -> i64 {
        // AF_UNSPEC dissolves the association of a datagram socket
        if sock.udp && raw.starts_with(&[0, 0]) {
            sock.state.lock().peer = None;
            return 0;
        }
        let to = match Addr::parse(raw, sock.v6) {
            Ok(to) => to,
            Err(e) => return e,
        };
        let v6only = sock.v6 && sock.v6only.load(Ordering::Acquire);
        if v6only && to.v4().is_some() {
            return ENETUNREACH;
        }
        let here = to.is_loopback() || to.is_any();
        sock.settle();
        let state = sock.state.lock().clone();
        if sock.udp {
            let to = if to.is_any() { Addr::loopback(to.v4().is_some(), to.port) } else { to };
            if here {
                if let Err(e) = sock.loop_port(&self.shared.loopback) {
                    return e;
                }
            } else {
                if state.local_only || v6only {
                    return ENETUNREACH;
                }
                if let Err(e) = reachable(to) {
                    return e;
                }
                sock.network_local_port();
            }
            let mut state = sock.state.lock();
            state.peer = Some(to);
            // a connected socket has an address of its own
            if here && (Addr { ip: state.ip, port: 0 }).is_any() {
                state.ip = Addr::loopback(to.v4().is_some(), 0).ip;
            }
            return 0;
        }
        if state.connecting.is_some() {
            return EALREADY;
        }
        if state.tcp.is_some() || state.listener.is_some() || state.local.as_ref().is_some_and(|l| l.listening()) {
            return EISCONN;
        }
        if here {
            if to.port == 0 {
                return ECONNREFUSED;
            }
            let from = state.local.as_ref().map_or(state.port, |l| l.port);
            let nonblock = sock.nonblock.load(Ordering::Acquire);
            return self.loop_connect(descriptor, to, from, sock.v6, nonblock);
        }
        if state.local_only || v6only {
            return ENETUNREACH;
        }
        let (ip, port) = match reachable(to) {
            Ok(to) => to,
            Err(e) => return e,
        };
        if sock.count.connections.fetch_add(1, Ordering::AcqRel) >= TCP_PER_RUN {
            sock.count.connections.fetch_sub(1, Ordering::AcqRel);
            return EAGAIN;
        }
        let started = self.unlocked(|| {
            net::reap();
            net::tcp_connect_start(ip, port, state.port)
        });
        let error = match started {
            Ok(tcp) => {
                let mut state = sock.state.lock();
                if state.tcp.is_none() {
                    (state.tcp, state.connecting, state.error) = (Some(tcp), Some(to), 0);
                    drop(state);
                    return self.finish_connect(sock);
                }
                net::tcp_abandon(tcp); // another thread was faster
                EALREADY
            }
            Err("too many connections") => EAGAIN,
            Err("address in use") => EADDRINUSE,
            Err(_) => ENETUNREACH,
        };
        sock.count.connections.fetch_sub(1, Ordering::AcqRel);
        error
    }

    /// The end of a `connect` over the network: a socket that does not wait says so at once.
    fn finish_connect(&mut self, sock: &Inet) -> i64 {
        loop {
            sock.settle();
            let (pending, error) = {
                let state = sock.state.lock();
                (state.connecting.is_some(), state.error)
            };
            if !pending {
                // a blocking call reports the error itself: none is left for SO_ERROR
                if error != 0 {
                    sock.take_error();
                }
                return error;
            }
            if sock.nonblock.load(Ordering::Acquire) {
                return EINPROGRESS;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    /// Sends `data` (to `to` for a datagram socket without a fixed peer).
    pub(super) fn inet_send(&mut self, sock: &Inet, data: &[u8], to: Option<&[u8]>, flags: u64) -> i64 {
        sock.settle();
        let state = sock.state.lock().clone();
        if state.connecting.is_some() {
            return if self.windows { ENOTCONN } else { EAGAIN };
        }
        if state.write_off {
            return self.broken_pipe(flags);
        }
        if !sock.udp {
            let Some(tcp) = state.tcp else { return ENOTCONN };
            if data.is_empty() {
                return 0;
            }
            let nonblock = flags & MSG_DONTWAIT != 0 || sock.nonblock.load(Ordering::Acquire);
            // one send at a time, so that two do not mix
            while sock.sending.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                if nonblock {
                    return EAGAIN;
                }
                if self.interrupted() {
                    return EINTR;
                }
                self.drive_overlapped(); // an overlapped send may have the turn
                self.sleep_unlocked(key(&sock.sending));
            }
            // into the connection's buffer: only a full one makes a blocking send wait
            let mut done = 0;
            let result = loop {
                match net::tcp_queue(tcp, &data[done..]) {
                    Ok(n) => done += n,
                    Err(_) if done > 0 => break done as i64,
                    Err(_) => break self.broken_pipe(flags),
                }
                if done == data.len() || (done > 0 && (nonblock || self.interrupted())) {
                    break done as i64;
                }
                if nonblock {
                    break EAGAIN;
                }
                if self.interrupted() {
                    break EINTR;
                }
                self.drive_overlapped();
                self.sleep_unlocked(key(&*self.shared.events));
            };
            sock.sending.store(false, Ordering::Release);
            task::wake(key(&sock.sending));
            return result;
        }
        let to = match to {
            Some(raw) => match Addr::parse(raw, sock.v6) {
                Ok(to) => to,
                Err(e) => return e,
            },
            None => match state.peer {
                Some(peer) => peer,
                None => return EDESTADDRREQ,
            },
        };
        let v6only = sock.v6 && sock.v6only.load(Ordering::Acquire);
        if v6only && to.v4().is_some() {
            return ENETUNREACH;
        }
        if to.is_loopback() || to.is_any() {
            return self.send_local(sock, data, to);
        }
        if state.local_only || v6only {
            return ENETUNREACH;
        }
        let (ip, port) = match reachable(to) {
            Ok(to) => to,
            Err(e) => return e,
        };
        if data.len() > DATAGRAM {
            return EMSGSIZE;
        }
        let from = sock.network_local_port();
        match self.unlocked(|| net::udp_send(ip, from, port, data)) {
            Ok(()) => data.len() as i64,
            Err(_) => ENETUNREACH,
        }
    }

    /// A datagram over loopback; like elsewhere it is no error when nobody takes it.
    fn send_local(&mut self, sock: &Inet, data: &[u8], to: Addr) -> i64 {
        if data.len() > loopback::DATAGRAM {
            return EMSGSIZE;
        }
        let v4 = to.v4().is_some();
        let to = if to.is_any() { Addr::loopback(v4, to.port) } else { to };
        let own = match sock.loop_port(&self.shared.loopback) {
            Ok(own) => own,
            Err(e) => return e,
        };
        if let Some(receiver) = self.shared.loopback.find(true, to) {
            // the sender is the address it is bound to; without one, this machine's
            let bound = Addr { ip: sock.state.lock().ip, port: own.port };
            let named = !bound.is_any() && bound.v4().is_some() == v4;
            receiver.deliver(if named { bound } else { Addr::loopback(v4, own.port) }, data);
            task::wake(key(&*self.shared.events));
        }
        data.len() as i64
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

    /// `listen`. On loopback only the run itself gets in, unless it was started with `--listen`: then the other runs of
    /// its console's session do, too (loopback.rs). On the network (also only with `--listen`) the port is open from
    /// here on, until the socket's last descriptor is closed.
    pub(super) fn inet_listen(&mut self, sock: &Inet, backlog: u64) -> i64 {
        if sock.udp {
            return EOPNOTSUPP;
        }
        let v6only = sock.v6 && sock.v6only.load(Ordering::Acquire);
        let mut state = sock.state.lock();
        if state.listener.is_some() {
            return 0;
        }
        if state.tcp.is_some() {
            return EINVAL;
        }
        if state.local_only {
            if let Some(local) = &state.local {
                local.listen(backlog);
            }
            return 0;
        }
        if !self.shared.inet.listen.load(Ordering::Acquire) {
            drop(state);
            return self.refuse_inbound();
        }
        let any = Addr { ip: state.ip, port: 0 };
        // `::` set to IPv6 alone after `bind`: there is nothing of it on the network
        if v6only && any.is_any() {
            return match self.shared.loopback.claim(false, false, true, state.port, true) {
                Ok(local) => {
                    local.listen(backlog);
                    (state.local, state.local_only) = (Some(local), true);
                    0
                }
                Err(e) => e,
            };
        }
        if net::own_ip().is_none() {
            return ENETUNREACH;
        }
        let port = match state.port {
            0 => net::ephemeral_port(),
            port => port,
        };
        // a socket for every address is reached over loopback, too
        let local = match any.is_any() {
            true => match self.shared.loopback.claim(false, true, any.v4().is_none(), port, sock.v6) {
                Ok(local) => Some(local),
                Err(e) => return e,
            },
            false => None,
        };
        let Some(listener) = net::tcp_listen(port, backlog.min(64) as usize) else { return EADDRINUSE };
        if let Some(local) = &local {
            local.listen(backlog);
        }
        (state.port, state.listener, state.local) = (port, Some(listener), local);
        0
    }

    /// The next connection of a listening socket, from the network or from loopback.
    pub(super) fn inet_accept(&mut self, sock: &Inet, nonblock: bool, wait: bool) -> Result<Accepted, i64> {
        let start = cpu::ticks();
        loop {
            let state = sock.state.lock().clone();
            let local = state.local.as_ref().filter(|l| l.listening());
            if state.listener.is_none() && local.is_none() {
                return Err(EINVAL);
            }
            if let Some(end) = local.and_then(|l| l.accept()) {
                task::wake(key(&*self.shared.events)); // room for one that waits to connect
                return Ok(Accepted::Local(end));
            }
            if let Some(listener) = state.listener {
                if sock.count.connections.fetch_add(1, Ordering::AcqRel) < TCP_PER_RUN {
                    if let Some(accepted) = net::tcp_accept(listener) {
                        let new = match Inet::new(false, sock.v6, nonblock, &sock.count) {
                            Ok(new) => new,
                            Err(e) => {
                                net::tcp_abandon(accepted.socket);
                                sock.count.connections.fetch_sub(1, Ordering::AcqRel);
                                return Err(e);
                            }
                        };
                        let peer = Addr::v4_of(accepted.peer.0, accepted.peer.1);
                        let mut fresh = new.state.lock();
                        (fresh.tcp, fresh.peer, fresh.port) = (Some(accepted.socket), Some(peer), state.port);
                        fresh.timeout = state.timeout;
                        if let Some(own) = net::own_ip() {
                            fresh.ip = Addr::v4_of(own, 0).ip;
                        }
                        drop(fresh);
                        return Ok(Accepted::Network(new, peer));
                    }
                }
                sock.count.connections.fetch_sub(1, Ordering::AcqRel);
            }
            let late = state.timeout != 0 && cpu::ticks() >= start + state.timeout;
            if !wait || sock.nonblock.load(Ordering::Acquire) || late {
                return Err(EAGAIN);
            }
            if self.interrupted() {
                return Err(EINTR);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    fn broken_pipe(&mut self, flags: u64) -> i64 {
        // a Windows program has no SIGPIPE
        if flags & MSG_NOSIGNAL == 0 && !self.windows {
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
    ) -> Result<(Vec<u8>, Option<Addr>, usize), i64> {
        let keep = flags & MSG_PEEK != 0;
        let wait = flags & MSG_DONTWAIT == 0 && !sock.nonblock.load(Ordering::Acquire);
        let start = cpu::ticks();
        let mut got = Vec::new();
        loop {
            sock.settle();
            let state = sock.state.lock().clone();
            if state.connecting.is_some() && self.windows {
                return Err(ENOTCONN);
            }
            if sock.udp {
                if let Some((from, mut data)) = state.local.as_ref().and_then(|l| l.take(state.peer, keep)) {
                    let whole = data.len();
                    data.truncate(max);
                    return Ok((data, Some(from), whole));
                }
                // not for a socket of this machine only, nor one that talks to it
                let here = state.local_only
                    || sock.v6 && sock.v6only.load(Ordering::Acquire)
                    || state.peer.is_some_and(|p| p.is_loopback());
                if !here {
                    let port = sock.network_local_port();
                    let filter = state.peer.and_then(|p| Some((p.v4()?, p.port)));
                    if let Some((ip, from, mut data)) = net::udp_take(port, filter, keep) {
                        let whole = data.len();
                        data.truncate(max);
                        return Ok((data, Some(Addr::v4_of(ip, from)), whole));
                    }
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
            self.drive_overlapped(); // the answer may wait for what this program still sends
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}
