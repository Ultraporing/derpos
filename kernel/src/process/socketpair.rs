//! Unix sockets that are born connected (`socketpair`, and what `accept` and `connect` of named ones give), made of two
//! pipes: each end reads one and writes the other. Also the names and options of every kind of socket.

use super::sock::*;
use super::*;
use pipe::{Pipe, PipeEnd};

const IPPROTO_IPV6: u64 = 41;
const IPV6_V6ONLY: u64 = 26;

impl Process {
    /// socketpair: two descriptors, each the other's peer.
    pub(super) fn socketpair(&mut self, domain: u64, kind: u64, protocol: u64, address: u64) -> i64 {
        if domain != AF_UNIX || protocol > 1 {
            return EAFNOSUPPORT;
        }
        let message = match kind & !(SOCK_NONBLOCK | SOCK_CLOEXEC) {
            SOCK_STREAM => false,
            SOCK_DGRAM | SOCK_SEQPACKET => true,
            _ => return EINVAL,
        };
        if !self.accessible(address, 8, true) {
            return EFAULT;
        }
        let (one, two) = (Pipe::of_type(message), Pipe::of_type(message));
        let mut ends = [PipeEnd::build(&one, false, Some(&two)), PipeEnd::build(&two, false, Some(&one))];
        for end in &mut ends {
            end.message_read.store(message, Ordering::Relaxed);
            end.nonblock.store(kind & SOCK_NONBLOCK != 0, Ordering::Relaxed);
        }
        let [first, second] = ends;
        match self.add_pipe_ends(first, second) {
            Ok((a, b)) => {
                for end in [a, b] {
                    self.close_on_exec(end as i64, kind & SOCK_CLOEXEC != 0);
                }
                usercopy::write(address, [a as i32, b as i32]);
                0
            }
            Err(error) => error,
        }
    }

    /// getsockname and getpeername.
    pub(super) fn socket_name(&mut self, descriptor: u64, address: u64, length: u64, peer: bool) -> i64 {
        let name = match self.sock_of(descriptor).as_deref() {
            Some(sock) => sock_name(sock, peer),
            None => Some(match self.loop_names(descriptor) {
                Some(names) => connected_name(&names, peer),
                None => (AF_UNIX as u16).to_le_bytes().to_vec(),
            }),
        };
        let Some(name) = name else { return ENOTCONN };
        if address == 0 {
            return EFAULT;
        }
        self.put_sockaddr(address, length, &name)
    }

    /// getsockopt at the socket level: what kind of socket this is, and that nothing went wrong.
    pub(super) fn socket_option(&mut self, descriptor: u64, level: u64, option: u64, value: u64, length: u64) -> i64 {
        const SOL_SOCKET: u64 = 1;
        let (kind, family) = match self.sock_of(descriptor).as_deref() {
            Some(sock) => sock_kind(sock),
            None if self.loop_names(descriptor).is_some() => connected_kind(&self.loop_names(descriptor).unwrap()),
            None => {
                let message = self.file(descriptor).and_then(|f| f.pipe.as_ref()).is_some_and(|e| e.pipe.is_message());
                (if message { SOCK_DGRAM } else { SOCK_STREAM }, AF_UNIX)
            }
        };
        let answer: u32 = match (level, option) {
            (SOL_SOCKET, 3) => kind as u32,                   // SO_TYPE
            (SOL_SOCKET, 4) => self.socket_error(descriptor), // SO_ERROR
            (SOL_SOCKET, 38) => 0,                            // SO_PROTOCOL
            (SOL_SOCKET, 7 | 8) => PIPE_SIZE as u32,          // SO_SNDBUF, SO_RCVBUF
            (SOL_SOCKET, 39) => family as u32,                // SO_DOMAIN
            (IPPROTO_IPV6, IPV6_V6ONLY) => match v6only(self.sock_of(descriptor).as_deref(), None) {
                Some(on) => on as u32,
                None => return ENOPROTOOPT,
            },
            _ => return ENOPROTOOPT,
        };
        let Some(room) = self.take::<4>(length).map(u32::from_le_bytes) else { return EFAULT };
        if self.put(value, &answer.to_le_bytes()[..(room as usize).min(4)]) != 0 {
            return EFAULT;
        }
        self.put(length, &room.min(4).to_le_bytes())
    }

    /// The addresses of a loopback connection, if the descriptor is one.
    pub(super) fn loop_names(&mut self, descriptor: u64) -> Option<Names> {
        self.file(descriptor)?.pipe.as_ref()?.names
    }

    /// setsockopt: the receive timeout and IPV6_V6ONLY mean something here; the rest is accepted.
    pub(super) fn set_option(&mut self, descriptor: u64, level: u64, option: u64, value: u64, length: u64) -> i64 {
        const SOL_SOCKET: u64 = 1;
        // the old SO_RCVTIMEO has the program's own `long`s; the new one two 64 bit values
        const SO_RCVTIMEO: u64 = 20;
        const SO_RCVTIMEO_NEW: u64 = 66;
        if level == IPPROTO_IPV6 && option == IPV6_V6ONLY && length >= 4 {
            let Some(on) = self.take::<4>(value) else { return EFAULT };
            v6only(self.sock_of(descriptor).as_deref(), Some(on != [0; 4]));
        }
        let narrow = self.compat_root != 0 && option == SO_RCVTIMEO;
        if level != SOL_SOCKET || !matches!(option, SO_RCVTIMEO | SO_RCVTIMEO_NEW) {
            return 0;
        }
        let (seconds, micro) = if narrow && length >= 8 {
            let Some(raw) = self.take::<8>(value) else { return EFAULT };
            let word = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) as u64;
            (word(0), word(4))
        } else if !narrow && length >= 16 {
            let Some(raw) = self.take::<16>(value) else { return EFAULT };
            let word = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
            (word(0), word(8))
        } else {
            return 0;
        };
        let ticks = seconds.min(3600) * cpu::TIMER_HZ + micro.min(999_999) * cpu::TIMER_HZ / 1_000_000;
        match self.sock_of(descriptor) {
            Some(sock) => set_timeout(Some(&*sock), ticks),
            // a plain pipe keeps blocking: the option belongs to sockets
            None if !self.is_socket(descriptor) => {}
            None => {
                if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.as_ref()) {
                    end.timeout.store(ticks, Ordering::Release);
                }
            }
        }
        0
    }

    /// Is the descriptor a socket?
    pub(super) fn is_socket(&mut self, descriptor: u64) -> bool {
        self.file(descriptor).is_some_and(|f| {
            f.pipe.as_ref().is_some_and(|e| e.out.is_some() || e.shut)
                || matches!(f.special, Some(fds::Special::Socket(_)))
        })
    }
}
