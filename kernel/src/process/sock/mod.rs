//! Sockets of Linux programs: TCP and UDP over the kernel's stack (inet.rs, inet_io.rs) and the run's loopback
//! (loopback.rs), named Unix stream sockets of one run (unix.rs), route netlink (netlink.rs) and the calls on them. Connected Unix sockets are pipe ends (socketpair.rs). Every pointer and
//! length comes from the program and is checked; the network is used with the rights of the session that started the
//! program, like `http` and `fetch`. A port is open to the network only while a program listens on it.

mod addr;
mod facade;
mod inet;
mod inet_io;
mod loopback;
mod msg;
mod netlink;
mod ping;
mod rights;
mod stream;
mod unix;

use super::*;
use pipe::PipeEnd;

pub(super) use addr::{AF_INET6, Names};
pub(super) use facade::{Stage, TcpOut};
pub(super) use inet::Count;
pub(super) use loopback::Table;
pub(super) use rights::{Passed, flying_bytes};
pub(super) use unix::Registry;

pub(super) const AF_UNIX: u64 = 1;
pub(super) const AF_INET: u64 = 2;
pub(super) const SOCK_STREAM: u64 = 1;
pub(super) const SOCK_DGRAM: u64 = 2;
pub(super) const SOCK_RAW: u64 = 3;
pub(super) const SOCK_SEQPACKET: u64 = 5;
pub(super) const SOCK_NONBLOCK: u64 = 0o4000;
pub(super) const SOCK_CLOEXEC: u64 = 0o2000000;
pub(super) const MSG_PEEK: u64 = 2;
pub(super) const MSG_TRUNC: u64 = 0x20;
pub(super) const MSG_DONTWAIT: u64 = 0x40;
pub(super) const MSG_WAITALL: u64 = 0x100;
pub(super) const MSG_NOSIGNAL: u64 = 0x4000;
pub(super) const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
pub(super) const ENOTSOCK: i64 = -88;
pub(super) const EDESTADDRREQ: i64 = -89;
pub(super) const EMSGSIZE: i64 = -90;
pub(super) const ENOPROTOOPT: i64 = -92;
pub(super) const EPROTONOSUPPORT: i64 = -93;
pub(super) const EOPNOTSUPP: i64 = -95;
pub(super) const EAFNOSUPPORT: i64 = -97;
pub(super) const EADDRINUSE: i64 = -98;
pub(super) const EADDRNOTAVAIL: i64 = -99;
pub(super) const ENETUNREACH: i64 = -101;
pub(super) const ECONNRESET: i64 = -104;
pub(super) const EISCONN: i64 = -106;
pub(super) const ENOTCONN: i64 = -107;
pub(super) const ECONNREFUSED: i64 = -111;
pub(super) const EALREADY: i64 = -114;
pub(super) const EINPROGRESS: i64 = -115;
pub(super) const EACCES: i64 = -13;
/// The most bytes one send or receive moves.
pub(super) const CHUNK: u64 = 64 << 10;

impl OpenFile {
    /// A copy of a socket that connected over loopback since becomes the connection.
    pub(super) fn join_stream(&mut self) {
        if let Some(fds::Special::Socket(sock)) = &self.special
            && let Sock::Inet(inet) = &**sock
            && let Some(end) = inet.stream()
        {
            (self.special, self.pipe) = (None, Some(end));
        }
    }
}

/// A socket that is not a pipe: an internet socket, or a Unix socket that is not connected.
pub(super) enum Sock {
    Inet(inet::Inet),
    Unix(unix::Unix),
    Netlink(netlink::Netlink),
    Ping(ping::Ping),
}

impl Sock {
    pub(super) fn nonblock(&self) -> &AtomicBool {
        match self {
            Sock::Inet(s) => &s.nonblock,
            Sock::Unix(s) => &s.nonblock,
            Sock::Netlink(s) => &s.nonblock,
            Sock::Ping(s) => &s.nonblock,
        }
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        match self {
            Sock::Inet(s) => s.ready(events),
            Sock::Unix(s) => s.ready(events),
            Sock::Netlink(s) => s.ready(events),
            Sock::Ping(s) => s.ready(events),
        }
    }

    pub(super) fn activity(&self) -> u64 {
        match self {
            Sock::Inet(s) => s.activity(),
            Sock::Unix(s) => s.activity(),
            Sock::Netlink(s) => s.activity(),
            Sock::Ping(s) => s.activity(),
        }
    }
}

impl Process {
    pub(super) fn sock_of(&mut self, descriptor: u64) -> Option<Arc<Sock>> {
        match self.special_of(descriptor) {
            Some(fds::Special::Socket(s)) => Some(s),
            _ => None,
        }
    }

    /// SO_RCVTIMEO of a socket in ticks; 0: none, or no socket.
    pub(in super::super) fn receive_timeout(&mut self, descriptor: u64) -> u64 {
        match self.sock_of(descriptor) {
            Some(sock) => match &*sock {
                Sock::Inet(s) => s.state.lock().timeout,
                Sock::Ping(s) => s.timeout(),
                Sock::Unix(_) | Sock::Netlink(_) => 0,
            },
            None => {
                self.file(descriptor).and_then(|f| f.pipe.as_ref()).map_or(0, |e| e.timeout.load(Ordering::Acquire))
            }
        }
    }

    /// The system calls 41 to 55, 288, 299 and 307.
    pub(super) fn socket_call(&mut self, number: u64, [a, b, c, d, e, f]: [u64; 6]) -> i64 {
        match number {
            41 => return self.socket(a, b, c),
            53 => return self.socketpair(a, b, c, d),
            _ => {}
        }
        if !self.is_socket(a) {
            return if self.file(a).is_some() || a < 3 { ENOTSOCK } else { EBADF };
        }
        match number {
            42 => self.connect(a, b, c),
            43 => self.accept(a, b, c, 0),
            288 => self.accept(a, b, c, d),
            44 => self.send_to(a, b, c, d, e, f),
            45 => self.receive_from(a, b, c, d, e, f),
            46 => self.send_message(a, b, c),
            47 => self.receive_message(a, b, c),
            307 => self.send_messages(a, b, c, d),
            299 => self.receive_messages(a, b, c, d),
            48 => self.shutdown(a, b),
            49 => self.bind(a, b, c),
            50 => self.listen(a, b),
            51 | 52 => self.socket_name(a, b, c, number == 52),
            54 => self.set_option(a, b, c, d, e),
            55 => self.socket_option(a, b, c, d, e),
            _ => ENOSYS,
        }
    }

    fn socket(&mut self, domain: u64, kind: u64, protocol: u64) -> i64 {
        let what = kind & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
        let nonblock = kind & SOCK_NONBLOCK != 0;
        let sock = match domain {
            AF_UNIX if protocol <= 1 && matches!(what, SOCK_STREAM | SOCK_SEQPACKET) => {
                Sock::Unix(unix::Unix::new(what == SOCK_SEQPACKET, nonblock))
            }
            // a datagram socket to a system logger that is not there
            AF_UNIX => return EPROTONOSUPPORT,
            AF_INET | AF_INET6 => match (what, protocol) {
                // ping: echo requests only (ping.rs)
                (SOCK_DGRAM | SOCK_RAW, ping::IPPROTO_ICMP | ping::IPPROTO_ICMPV6)
                    if (protocol == ping::IPPROTO_ICMPV6) == (domain == AF_INET6) =>
                {
                    match ping::Ping::new(what == SOCK_RAW, domain == AF_INET6, nonblock, &self.shared.inet) {
                        Ok(s) => Sock::Ping(s),
                        Err(e) => return e,
                    }
                }
                (SOCK_STREAM, 0 | 6) | (SOCK_DGRAM, 0 | 17) => {
                    match inet::Inet::new(what == SOCK_DGRAM, domain == AF_INET6, nonblock, &self.shared.inet) {
                        Ok(s) => Sock::Inet(s),
                        Err(e) => return e,
                    }
                }
                _ => return EPROTONOSUPPORT, // other raw sockets
            },
            netlink::AF_NETLINK if protocol == 0 && matches!(what, SOCK_RAW | SOCK_DGRAM) => {
                Sock::Netlink(netlink::Netlink::new(nonblock, self.id as u32))
            }
            netlink::AF_NETLINK => return EPROTONOSUPPORT,
            _ => return EAFNOSUPPORT,
        };
        let descriptor = self.add_special(fds::Special::Socket(Arc::new(sock)));
        self.close_on_exec(descriptor, kind & SOCK_CLOEXEC != 0)
    }

    /// A `struct sockaddr` of the program, at most `sockaddr_un`.
    pub(super) fn sockaddr(&mut self, address: u64, length: u64) -> Result<Vec<u8>, i64> {
        if !(2..=110).contains(&length) {
            return Err(EINVAL);
        }
        if !self.accessible(address, length, false) {
            return Err(EFAULT);
        }
        Ok(usercopy::vec(address, length as usize))
    }

    /// Writes an address and its length, as far as the program's room goes (`length` holds it).
    pub(super) fn put_sockaddr(&mut self, address: u64, length: u64, value: &[u8]) -> i64 {
        if address == 0 {
            return 0;
        }
        let Some(room) = self.take::<4>(length).map(u32::from_le_bytes) else { return EFAULT };
        if self.put(address, &value[..value.len().min(room as usize)]) != 0 {
            return EFAULT;
        }
        self.put(length, &(value.len() as u32).to_le_bytes())
    }

    fn connect(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        let raw = match self.sockaddr(address, length) {
            Ok(raw) => raw,
            Err(e) => return e,
        };
        self.connect_raw(descriptor, &raw)
    }

    fn connect_raw(&mut self, descriptor: u64, raw: &[u8]) -> i64 {
        match self.sock_of(descriptor).as_deref() {
            Some(Sock::Inet(s)) => self.inet_connect(descriptor, s, raw),
            Some(Sock::Unix(s)) => self.unix_connect(descriptor, s, raw),
            Some(Sock::Netlink(_)) => netlink_address(raw),
            Some(Sock::Ping(s)) => s.connect(raw),
            None => EISCONN,
        }
    }

    fn bind(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        let raw = match self.sockaddr(address, length) {
            Ok(raw) => raw,
            Err(e) => return e,
        };
        self.bind_raw(descriptor, &raw)
    }

    fn bind_raw(&mut self, descriptor: u64, raw: &[u8]) -> i64 {
        match self.sock_of(descriptor) {
            Some(sock) => match &*sock {
                Sock::Inet(s) if s.unasked(raw) => self.refuse_inbound(),
                Sock::Inet(s) => s.bind(raw, &self.shared.loopback),
                Sock::Unix(_) => self.unix_bind(&sock, raw),
                Sock::Netlink(_) => netlink_address(raw),
                Sock::Ping(s) => s.bind(raw),
            },
            None => EINVAL,
        }
    }

    fn listen(&mut self, descriptor: u64, backlog: u64) -> i64 {
        match self.sock_of(descriptor).as_deref() {
            Some(Sock::Unix(s)) => s.listen(backlog),
            Some(Sock::Inet(s)) => self.inet_listen(s, backlog),
            Some(Sock::Netlink(_) | Sock::Ping(_)) => EOPNOTSUPP,
            None => EINVAL,
        }
    }

    fn accept(&mut self, descriptor: u64, address: u64, length: u64, flags: u64) -> i64 {
        if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
            return EINVAL;
        }
        match self.sock_of(descriptor).as_deref() {
            Some(Sock::Unix(s)) => self.unix_accept(s, address, length, flags),
            Some(Sock::Inet(s)) => {
                let new = match self.inet_accept(s, flags & SOCK_NONBLOCK != 0, true) {
                    Ok(accepted) => accepted,
                    Err(e) => return e,
                };
                let (descriptor, peer) = match new {
                    inet_io::Accepted::Network(new, peer) => {
                        (self.add_special(fds::Special::Socket(Arc::new(Sock::Inet(new)))), peer.raw(s.v6))
                    }
                    inet_io::Accepted::Local(end) => {
                        end.nonblock.store(flags & SOCK_NONBLOCK != 0, Ordering::Release);
                        // the listener's SO_RCVTIMEO is its connections'
                        end.timeout.store(s.state.lock().timeout, Ordering::Release);
                        let Some(names) = end.names else { return EINVAL };
                        (self.add_pipe(end), names.peer.raw(names.v6))
                    }
                };
                if descriptor >= 0 && self.put_sockaddr(address, length, &peer) != 0 {
                    self.close(descriptor as u64);
                    return EFAULT;
                }
                self.close_on_exec(descriptor, flags & SOCK_CLOEXEC != 0)
            }
            Some(Sock::Netlink(_) | Sock::Ping(_)) => EOPNOTSUPP,
            None => EINVAL,
        }
    }

    fn shutdown(&mut self, descriptor: u64, how: u64) -> i64 {
        if how > 2 {
            return EINVAL;
        }
        if let Some(sock) = self.sock_of(descriptor) {
            return match &*sock {
                Sock::Inet(s) => s.shutdown(how),
                Sock::Unix(_) => ENOTCONN,
                Sock::Netlink(_) | Sock::Ping(_) => EOPNOTSUPP,
            };
        }
        // a connected pair: this descriptor stops writing, the peer sees the end once no copy writes
        if how > 0
            && let Some(file) = self.file(descriptor)
            && let Some(end) = file.pipe.as_ref()
        {
            let mut read = PipeEnd::new(&end.pipe, false);
            read.shut = true;
            read.message_read = end.message_read.clone();
            read.names = end.names;
            read.timeout = end.timeout.clone();
            read.nonblock.store(end.nonblock.load(Ordering::Acquire), Ordering::Release);
            file.pipe = Some(read);
        }
        0
    }

    /// The ioctls of sockets: FIONREAD and FIONBIO. None for everything else.
    pub(super) fn socket_ioctl(&mut self, descriptor: u64, request: u64, argument: u64) -> Option<i64> {
        const FIONREAD: u64 = 0x541B;
        const FIONBIO: u64 = 0x5421;
        if !matches!(request, FIONREAD | FIONBIO) || !self.is_socket(descriptor) {
            return None;
        }
        if request == FIONBIO {
            let Some(on) = self.take::<4>(argument) else { return Some(EFAULT) };
            self.file(descriptor)?.set_nonblock(on != [0; 4]);
            return Some(0);
        }
        let waiting = match self.sock_of(descriptor) {
            Some(sock) => match &*sock {
                Sock::Inet(s) => s.waiting(),
                Sock::Unix(_) => 0,
                Sock::Netlink(s) => s.waiting(),
                Sock::Ping(s) => s.waiting(),
            },
            None => self.file(descriptor)?.pipe.as_ref()?.pipe.bytes.lock().len(),
        };
        Some(self.put(argument, &(waiting as u32).to_le_bytes()))
    }
}

/// The address getsockname (or, with `peer`, getpeername) gives; None for a peer that is not there.
pub(super) fn sock_name(sock: &Sock, peer: bool) -> Option<Vec<u8>> {
    match sock {
        Sock::Inet(s) if peer => s.peer().map(|a| a.raw(s.v6)),
        Sock::Inet(s) => Some(s.name().raw(s.v6)),
        Sock::Unix(_) if peer => None,
        Sock::Unix(s) => Some(unix::address_of(s.name().as_deref())),
        Sock::Netlink(s) => Some(netlink::address(if peer { 0 } else { s.pid })),
        Sock::Ping(s) if peer => s.peer().map(|a| a.raw(s.v6)),
        Sock::Ping(s) => Some(s.name().raw(s.v6)),
    }
}

/// The same of a loopback connection.
pub(super) fn connected_name(names: &Names, peer: bool) -> Vec<u8> {
    if peer { names.peer.raw(names.v6) } else { names.local.raw(names.v6) }
}

/// (SO_TYPE, SO_DOMAIN).
pub(super) fn sock_kind(sock: &Sock) -> (u64, u64) {
    let family = |v6: bool| if v6 { AF_INET6 } else { AF_INET };
    match sock {
        Sock::Inet(s) => (if s.udp { SOCK_DGRAM } else { SOCK_STREAM }, family(s.v6)),
        Sock::Unix(s) => (if s.is_message() { SOCK_SEQPACKET } else { SOCK_STREAM }, AF_UNIX),
        Sock::Netlink(_) => (SOCK_RAW, netlink::AF_NETLINK),
        Sock::Ping(s) => (if s.raw { SOCK_RAW } else { SOCK_DGRAM }, family(s.v6)),
    }
}

pub(super) fn connected_kind(names: &Names) -> (u64, u64) {
    (SOCK_STREAM, if names.v6 { AF_INET6 } else { AF_INET })
}

/// IPV6_V6ONLY of an IPv6 socket, set to `on` if given.
pub(super) fn v6only(sock: Option<&Sock>, on: Option<bool>) -> Option<bool> {
    let Some(Sock::Inet(s)) = sock else { return None };
    if !s.v6 {
        return None;
    }
    if let Some(on) = on {
        s.v6only.store(on, Ordering::Release);
    }
    Some(s.v6only.load(Ordering::Acquire))
}

/// `bind` and `connect` of a netlink socket only look at the family: the port is the program's.
fn netlink_address(raw: &[u8]) -> i64 {
    if raw.len() >= 2 && raw[..2] == (netlink::AF_NETLINK as u16).to_le_bytes() { 0 } else { EINVAL }
}

pub(super) fn set_timeout(sock: Option<&Sock>, ticks: u64) {
    match sock {
        Some(Sock::Inet(s)) => s.set_timeout(ticks),
        Some(Sock::Ping(s)) => s.set_timeout(ticks),
        _ => {}
    }
}
