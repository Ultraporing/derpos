//! Unix sockets that are born connected (`socketpair`, and what `accept` and `connect` of named ones give), made of two
//! pipes: each end reads one and writes the other. Also the names and options of every kind of socket.

use super::sock::*;
use super::*;
use pipe::{Pipe, PipeEnd};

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
                // SAFETY: checked above to be writable
                unsafe { (address as *mut [i32; 2]).write_unaligned([a as i32, b as i32]) }
                0
            }
            Err(error) => error,
        }
    }

    /// getsockname and getpeername.
    pub(super) fn socket_name(&mut self, descriptor: u64, address: u64, length: u64, peer: bool) -> i64 {
        let name = match self.sock_of(descriptor).as_deref() {
            Some(sock) => match sock_name(sock, peer) {
                Some(name) => name,
                None => return ENOTCONN,
            },
            None => (AF_UNIX as u16).to_le_bytes().to_vec(),
        };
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
            None => {
                let message = self.file(descriptor).and_then(|f| f.pipe.as_ref()).is_some_and(|e| e.pipe.is_message());
                (if message { SOCK_DGRAM } else { SOCK_STREAM }, AF_UNIX)
            }
        };
        let answer: u32 = match (level, option) {
            (SOL_SOCKET, 3) => kind as u32,          // SO_TYPE
            (SOL_SOCKET, 4 | 38) => 0,               // SO_ERROR (connect reports at once), SO_PROTOCOL
            (SOL_SOCKET, 7 | 8) => PIPE_SIZE as u32, // SO_SNDBUF, SO_RCVBUF
            (SOL_SOCKET, 39) => family as u32,       // SO_DOMAIN
            _ => return ENOPROTOOPT,
        };
        let Some(room) = self.take::<4>(length).map(u32::from_le_bytes) else { return EFAULT };
        if self.put(value, &answer.to_le_bytes()[..(room as usize).min(4)]) != 0 {
            return EFAULT;
        }
        self.put(length, &room.min(4).to_le_bytes())
    }

    /// setsockopt: only the receive timeout means something here; the rest is accepted.
    pub(super) fn set_option(&mut self, descriptor: u64, level: u64, option: u64, value: u64, length: u64) -> i64 {
        const SOL_SOCKET: u64 = 1;
        const SO_RCVTIMEO: u64 = 20;
        if level == SOL_SOCKET && option == SO_RCVTIMEO && length >= 16 {
            let Some(raw) = self.take::<16>(value) else { return EFAULT };
            let seconds = u64::from_le_bytes(raw[..8].try_into().unwrap()).min(3600);
            let micro = u64::from_le_bytes(raw[8..].try_into().unwrap()).min(999_999);
            set_timeout(
                self.sock_of(descriptor).as_deref(),
                seconds * cpu::TIMER_HZ + micro * cpu::TIMER_HZ / 1_000_000,
            );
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
