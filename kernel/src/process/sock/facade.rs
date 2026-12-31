//! The sockets as the Windows layer uses them (winapi/winsock): the same sockets, rights and limits as a Linux
//! program's, on descriptors, with addresses as Linux `struct sockaddr` bytes and errors as Linux error numbers.

use super::*;
use crate::net;

/// What a socket is and what it is doing.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::process) enum Stage {
    Datagram,
    /// A stream socket that is neither connected nor listening.
    Idle,
    Listening,
    Connected,
}

impl Process {
    /// Is the descriptor an internet socket, connected over loopback or not?
    pub(in crate::process) fn is_inet_socket(&mut self, descriptor: u64) -> bool {
        matches!(self.sock_of(descriptor).as_deref(), Some(Sock::Inet(_))) || self.loop_names(descriptor).is_some()
    }

    /// A new TCP or UDP socket. An IPv6 one starts IPv6 only, as on Windows.
    pub(in crate::process) fn open_inet(&mut self, v6: bool, udp: bool) -> i64 {
        let family = if v6 { AF_INET6 } else { AF_INET };
        let descriptor = self.socket(family, if udp { SOCK_DGRAM } else { SOCK_STREAM }, 0);
        if v6 && descriptor >= 0 {
            v6only(self.sock_of(descriptor as u64).as_deref(), Some(true));
        }
        descriptor
    }

    pub(in crate::process) fn bind_inet(&mut self, descriptor: u64, raw: &[u8]) -> i64 {
        self.bind_raw(descriptor, raw)
    }

    pub(in crate::process) fn connect_inet(&mut self, descriptor: u64, raw: &[u8]) -> i64 {
        self.connect_raw(descriptor, raw)
    }

    pub(in crate::process) fn listen_inet(&mut self, descriptor: u64, backlog: u64) -> i64 {
        self.listen(descriptor, backlog)
    }

    /// The next connection; it is non-blocking if the listener is.
    pub(in crate::process) fn accept_inet(&mut self, descriptor: u64) -> i64 {
        let nonblock = self.file(descriptor).is_some_and(|f| f.nonblock());
        self.accept(descriptor, 0, 0, if nonblock { SOCK_NONBLOCK } else { 0 })
    }

    /// Never raises SIGPIPE: a Windows program has none.
    pub(in crate::process) fn send_inet(
        &mut self,
        descriptor: u64,
        data: Vec<u8>,
        to: Option<&[u8]>,
        flags: u64,
    ) -> i64 {
        self.send_data(descriptor, data, to, flags | MSG_NOSIGNAL)
    }

    /// Receives into buffers of the program: the bytes, the sender of a datagram and whether it was cut.
    pub(in crate::process) fn receive_inet(
        &mut self,
        descriptor: u64,
        buffers: &[(u64, u64)],
        flags: u64,
    ) -> Result<(i64, Option<Vec<u8>>, bool), i64> {
        self.receive_into(descriptor, buffers, flags)
    }

    /// As on Windows it is the socket that stops, so the copies this program has of a loopback connection stop too
    /// (copies another process got keep their side open).
    pub(in crate::process) fn shutdown_inet(&mut self, descriptor: u64, how: u64) -> i64 {
        let Some(own) = self.file(descriptor).and_then(|f| f.pipe.as_ref()).map(|e| e.pipe.clone()) else {
            return self.shutdown(descriptor, how);
        };
        let copies: Vec<u64> = (3..3 + self.files.len() as u64)
            .filter(|&d| self.file(d).and_then(|f| f.pipe.as_ref()).is_some_and(|e| Arc::ptr_eq(&e.pipe, &own)))
            .collect();
        copies.into_iter().map(|d| self.shutdown(d, how)).find(|&r| r < 0).unwrap_or(0)
    }

    /// The local address, or the peer's; None without a peer.
    pub(in crate::process) fn inet_name(&mut self, descriptor: u64, peer: bool) -> Option<Vec<u8>> {
        match self.sock_of(descriptor) {
            Some(sock) => sock_name(&sock, peer),
            None => self.loop_names(descriptor).map(|names| connected_name(&names, peer)),
        }
    }

    pub(in crate::process) fn inet_stage(&mut self, descriptor: u64) -> Stage {
        let Some(sock) = self.sock_of(descriptor) else { return Stage::Connected };
        let Sock::Inet(s) = &*sock else { return Stage::Idle };
        if s.udp {
            return Stage::Datagram;
        }
        s.settle();
        let state = s.state.lock();
        if state.listener.is_some() || state.local.as_ref().is_some_and(|l| l.listening()) {
            Stage::Listening
        } else if state.peer.is_some() {
            Stage::Connected
        } else {
            Stage::Idle
        }
    }

    /// Has the other end of a connection closed its side?
    pub(in crate::process) fn inet_peer_closed(&mut self, descriptor: u64) -> bool {
        if let Some(sock) = self.sock_of(descriptor) {
            let Sock::Inet(s) = &*sock else { return false };
            let tcp = s.state.lock().tcp;
            return tcp.is_some_and(|tcp| crate::net::tcp_status(tcp).1);
        }
        self.file(descriptor)
            .and_then(|f| f.pipe.as_ref())
            .is_some_and(|end| end.pipe.writers.load(Ordering::Acquire) == 0)
    }

    /// SO_ERROR: what a `connect` that did not wait failed with (a Linux error number), which is taken.
    pub(in crate::process) fn socket_error(&mut self, descriptor: u64) -> u32 {
        match self.sock_of(descriptor).as_deref() {
            Some(Sock::Inet(s)) => (-s.take_error()) as u32,
            _ => 0,
        }
    }

    /// Is a `connect` over the network under way?
    pub(in crate::process) fn inet_connecting(&mut self, descriptor: u64) -> bool {
        let Some(sock) = self.sock_of(descriptor) else { return false };
        let Sock::Inet(s) = &*sock else { return false };
        s.settle();
        s.state.lock().connecting.is_some()
    }

    /// The error of a failed `connect` without taking it (a negative Linux error number, 0: none).
    pub(in crate::process) fn inet_failure(&mut self, descriptor: u64) -> i64 {
        let Some(sock) = self.sock_of(descriptor) else { return 0 };
        let Sock::Inet(s) = &*sock else { return 0 };
        s.settle();
        s.state.lock().error
    }

    /// Records the failure of a `connect` that failed at once on a socket that does not wait.
    pub(in crate::process) fn inet_set_failure(&mut self, descriptor: u64, error: i64) {
        if let Some(Sock::Inet(s)) = self.sock_of(descriptor).as_deref() {
            s.state.lock().error = error;
        }
    }

    /// Was the connection cut off by a reset (and not closed in order)?
    pub(in crate::process) fn inet_was_reset(&mut self, descriptor: u64) -> bool {
        let Some(sock) = self.sock_of(descriptor) else { return false };
        let Sock::Inet(s) = &*sock else { return false };
        let tcp = s.state.lock().tcp;
        tcp.is_some_and(crate::net::tcp_was_reset)
    }

    /// Bytes a read would get at once.
    pub(in crate::process) fn inet_waiting(&mut self, descriptor: u64) -> usize {
        match self.sock_of(descriptor) {
            Some(sock) => match &*sock {
                Sock::Inet(s) => s.waiting(),
                _ => 0,
            },
            None => self.file(descriptor).and_then(|f| f.pipe.as_ref()).map_or(0, |e| e.pipe.bytes.lock().len()),
        }
    }

    /// IPV6_V6ONLY of an IPv6 socket, set to `on` if given.
    pub(in crate::process) fn inet_v6only(&mut self, descriptor: u64, on: Option<bool>) -> Option<bool> {
        v6only(self.sock_of(descriptor).as_deref(), on)
    }

    /// SO_RCVTIMEO in ticks (0: no limit), set to `ticks` if given.
    pub(in crate::process) fn inet_timeout(&mut self, descriptor: u64, ticks: Option<u64>) -> u64 {
        if let Some(ticks) = ticks {
            match self.sock_of(descriptor) {
                Some(sock) => set_timeout(Some(&sock), ticks),
                None => {
                    if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.as_ref()) {
                        end.timeout.store(ticks, Ordering::Release);
                    }
                }
            }
        }
        self.receive_timeout(descriptor)
    }

    /// An IPv4 address for a name, from the DNS server.
    pub(in crate::process) fn resolve_name(&mut self, name: &str) -> Result<[u8; 4], &'static str> {
        self.unlocked(|| crate::net::resolve(name))
    }
}

impl Process {
    /// Takes the next connection of `listener` into the unused socket `into`, without waiting: 0, or a Linux error
    /// (-11: nothing is there).
    pub(in crate::process) fn accept_into(&mut self, listener: u64, into: u64) -> i64 {
        let (Some(from), Some(target)) = (self.sock_of(listener), self.sock_of(into)) else { return ENOTSOCK };
        let (Sock::Inet(listening), Sock::Inet(socket)) = (&*from, &*target) else { return ENOTSOCK };
        match self.inet_accept(listening, false, false) {
            Ok(inet_io::Accepted::Network(new, _)) => {
                let mut fresh = new.state.lock();
                let mut state = socket.state.lock();
                (state.tcp, state.peer, state.port, state.ip) = (fresh.tcp.take(), fresh.peer, fresh.port, fresh.ip);
                0
            }
            Ok(inet_io::Accepted::Local(end)) => {
                end.nonblock.store(socket.nonblock.load(Ordering::Acquire), Ordering::Release);
                socket.join(end);
                self.file(into); // the descriptor turns into the connection
                0
            }
            Err(e) => e,
        }
    }

    /// Is `into` a stream socket of the listener's family that was never used?
    pub(in crate::process) fn inet_unused(&mut self, into: u64, listener: u64) -> bool {
        let (Some(from), Some(target)) = (self.sock_of(listener), self.sock_of(into)) else { return false };
        let (Sock::Inet(listening), Sock::Inet(s)) = (&*from, &*target) else { return false };
        let state = s.state.lock();
        !s.udp && s.v6 == listening.v6 && state.tcp.is_none() && state.listener.is_none() && state.local.is_none()
    }

    /// Was `bind` called (which `ConnectEx` asks for)?
    pub(in crate::process) fn inet_bound(&mut self, descriptor: u64) -> bool {
        let Some(sock) = self.sock_of(descriptor) else { return false };
        matches!(&*sock, Sock::Inet(s) if s.state.lock().bound)
    }

    /// Makes a connected socket a new one (`DisconnectEx` with `TF_REUSE_SOCKET`).
    pub(in crate::process) fn recycle_inet(&mut self, descriptor: u64) {
        let v6 = match self.sock_of(descriptor).as_deref() {
            Some(Sock::Inet(s)) => s.v6,
            _ => match self.loop_names(descriptor) {
                Some(names) => names.v6,
                None => return,
            },
        };
        let Ok(fresh) = inet::Inet::new(false, v6, false, &self.shared.inet) else { return };
        fresh.v6only.store(v6, Ordering::Release);
        if let Some(file) = self.file(descriptor) {
            file.pipe = None;
            file.special = Some(fds::Special::Socket(Arc::new(Sock::Inet(fresh))));
        }
    }
}

/// A send on a connection to the network that is under way. It holds the socket's turn to send until it is dropped;
/// what was not acknowledged by then is not sent again.
pub(in crate::process) struct TcpOut {
    sock: Arc<Sock>,
    socket: net::Socket,
    sending: net::Sending,
}

impl Drop for TcpOut {
    fn drop(&mut self) {
        if let Sock::Inet(s) = &*self.sock {
            s.sending.store(false, Ordering::Release);
            task::wake(key(&s.sending));
        }
    }
}

impl Process {
    /// Is the socket a TCP connection to the network (not one of this machine, which is a pipe)?
    pub(in crate::process) fn inet_network_stream(&mut self, descriptor: u64) -> bool {
        let Some(sock) = self.sock_of(descriptor) else { return false };
        matches!(&*sock, Sock::Inet(s) if !s.udp && s.state.lock().tcp.is_some())
    }

    /// Goes on with sending `data` on a network connection without ever waiting. None while it is under way (or
    /// another send of the socket has the turn), then the bytes or a Linux error.
    pub(in crate::process) fn tcp_out(
        &mut self,
        descriptor: u64,
        data: &[u8],
        out: &mut Option<TcpOut>,
    ) -> Option<i64> {
        let Some(sock) = self.sock_of(descriptor) else { return Some(ENOTSOCK) };
        let Sock::Inet(s) = &*sock else { return Some(ENOTSOCK) };
        s.settle();
        let (tcp, write_off) = {
            let state = s.state.lock();
            (state.tcp, state.write_off)
        };
        let Some(socket) = tcp.filter(|_| !write_off) else { return Some(EPIPE) };
        if out.is_none() {
            if s.sending.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                return None;
            }
            match net::tcp_send_start(socket, data.len()) {
                Ok(sending) => *out = Some(TcpOut { sock: sock.clone(), socket, sending }),
                Err(_) => {
                    s.sending.store(false, Ordering::Release);
                    return Some(EPIPE);
                }
            }
        }
        let going = out.as_mut()?;
        match net::tcp_send_step(going.socket, data, &mut going.sending)? {
            Ok(()) => Some(data.len() as i64),
            Err("connection lost" | "not connected") => Some(EPIPE),
            Err(_) => Some(ETIMEDOUT),
        }
    }
}
