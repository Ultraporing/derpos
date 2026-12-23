//! Unix sockets that are born connected (`socketpair`), made of two pipes: each end reads one and writes the other.
//! `sendto` and `recvfrom` on them are plain writes and reads. There are no named sockets and no network sockets.

use super::*;
use pipe::{Pipe, PipeEnd};

const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_SEQPACKET: u64 = 5;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const EAFNOSUPPORT: i64 = -97;
const ENOTSOCK: i64 = -88;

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

    /// getsockname, getpeername: an unnamed Unix socket (only the family).
    pub(super) fn socket_name(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        if !self.is_socket(descriptor) {
            return ENOTSOCK;
        }
        let Some(room) = self.take::<4>(length).map(u32::from_le_bytes) else { return EFAULT };
        let family = (AF_UNIX as u16).to_le_bytes();
        if self.put(address, &family[..(room as usize).min(2)]) != 0 {
            return EFAULT;
        }
        self.put(length, &2u32.to_le_bytes())
    }

    /// getsockopt at the socket level: what kind of socket this is, and that nothing went wrong.
    pub(super) fn socket_option(&mut self, descriptor: u64, level: u64, option: u64, value: u64, length: u64) -> i64 {
        const SOL_SOCKET: u64 = 1;
        if !self.is_socket(descriptor) {
            return ENOTSOCK;
        }
        let message = self.file(descriptor).and_then(|f| f.pipe.as_ref()).is_some_and(|e| e.pipe.is_message());
        let answer: u32 = match (level, option) {
            (SOL_SOCKET, 3) => (if message { SOCK_DGRAM } else { SOCK_STREAM }) as u32, // SO_TYPE
            (SOL_SOCKET, 4 | 38) => 0,                                                  // SO_ERROR, SO_PROTOCOL
            (SOL_SOCKET, 7 | 8) => PIPE_SIZE as u32,                                    // SO_SNDBUF, SO_RCVBUF
            (SOL_SOCKET, 39) => AF_UNIX as u32,                                         // SO_DOMAIN
            _ => return -92,                                                            // ENOPROTOOPT
        };
        let Some(room) = self.take::<4>(length).map(u32::from_le_bytes) else { return EFAULT };
        if self.put(value, &answer.to_le_bytes()[..(room as usize).min(4)]) != 0 {
            return EFAULT;
        }
        self.put(length, &room.min(4).to_le_bytes())
    }

    /// Is the descriptor an end of a socket pair?
    pub(super) fn is_socket(&mut self, descriptor: u64) -> bool {
        self.file(descriptor).is_some_and(|f| f.pipe.as_ref().is_some_and(|e| e.out.is_some()))
    }

    /// sendto (44) and recvfrom (45) without an address: the peer is the only one there is.
    pub(super) fn transfer(&mut self, send: bool, descriptor: u64, address: u64, length: u64, flags: u64) -> i64 {
        const MSG_DONTWAIT: u64 = 0x40;
        const MSG_NOSIGNAL: u64 = 0x4000;
        if !self.is_socket(descriptor) {
            return ENOTSOCK;
        }
        if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 {
            return -95; // EOPNOTSUPP: peeking and out of band data are not there
        }
        let end = self.file(descriptor).and_then(|f| f.pipe.clone());
        let Some(end) = end else { return EBADF };
        let nonblock = &end.nonblock;
        let before = nonblock.load(Ordering::Acquire);
        nonblock.store(before || flags & MSG_DONTWAIT != 0, Ordering::Release);
        let done = if send {
            self.write_pipe(&end, address, length, flags & MSG_NOSIGNAL == 0)
        } else {
            self.read(descriptor, address, length)
        };
        nonblock.store(before, Ordering::Release);
        done
    }
}
