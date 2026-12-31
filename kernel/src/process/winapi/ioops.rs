//! What an operation on a pipe does (overlapped.rs queues those that cannot end at once): read, write, a write with
//! the read of its answer, waiting for a client. Each step does what can be done now and never waits.

use super::winsock::overlapped::SocketOp;
use super::*;
use crate::process::named::Instance;

// NTSTATUS values and the error Windows says for them
pub(super) const BROKEN: u32 = 0xC000_014B;
pub(super) const CLOSING: u32 = 0xC000_00B1;
pub(super) const CANCELLED: u32 = 0xC000_0120;
pub(super) const END_OF_FILE: u32 = 0xC000_0011;
pub(super) const OVERFLOW: u32 = 0x8000_0005;
pub(super) const NO_ACCESS: u32 = 0xC000_0005;
pub(super) const DENIED: u32 = 0xC000_0022;
pub(super) const PIPE_EMPTY: u32 = 0xC000_00D9;
pub(super) const PIPE_BUSY: u32 = 0xC000_00AE;
pub(super) const PIPE_STATE: u32 = 0xC000_00AD;
pub(super) const READ_MODE: u32 = 0xC000_00B4;
pub(super) const INSUFFICIENT: u32 = 0xC000_009A;
const ERRORS: [(u32, u32); 15] = [
    // sockets: reset, refused, unreachable, no answer
    (0xC000_020D, 64),
    (0xC000_0236, 1225),
    (0xC000_023C, 1231),
    (0xC000_00B5, 121),
    (BROKEN, 109),
    (CLOSING, 232),
    (CANCELLED, 995),
    (END_OF_FILE, 38),
    (OVERFLOW, 234),
    (NO_ACCESS, 998),
    (PIPE_EMPTY, 232),
    (PIPE_BUSY, 231),
    (PIPE_STATE, 230),
    (READ_MODE, 230),
    (INSUFFICIENT, 1450),
];

/// The error code of a status: 0 for success, "access denied" for what has none here.
pub(super) fn error_of(status: u32) -> u32 {
    if status == 0 {
        return 0;
    }
    ERRORS.iter().find(|e| e.0 == status).map_or(5, |e| e.1)
}

/// Whether the call that got this status failed: it left no operation (a message cut short is a warning only).
pub(super) fn is_failure(status: u32) -> bool {
    status >> 30 == 3
}

pub(super) struct Reading {
    pub(super) pipe: Arc<Pipe>,
    pub(super) message: Arc<AtomicBool>,
    pub(super) buffer: u64,
    pub(super) length: usize,
}

pub(super) struct Writing {
    pub(super) target: Arc<Pipe>,
    pub(super) data: Vec<u8>,
    pub(super) done: usize,
}

pub(super) enum Op {
    Read(Reading),
    Write(Writing),
    /// TransactNamedPipe: the request, then the answer.
    Transact(Writing, Reading),
    Connect(Arc<Instance>),
    /// A receive, `AcceptEx` or `ConnectEx` of a socket (winsock/overlapped.rs).
    Socket(SocketOp),
}

impl Op {
    pub(super) fn written(&self) -> Option<&Writing> {
        match self {
            Op::Write(w) | Op::Transact(w, _) => Some(w),
            _ => None,
        }
    }

    fn read(&self) -> Option<&Reading> {
        match self {
            Op::Read(r) | Op::Transact(_, r) => Some(r),
            _ => None,
        }
    }

    /// The bytes of the program's data that the operation keeps in the kernel while it waits.
    pub(super) fn held(&self) -> u64 {
        match self {
            Op::Socket(socket) => socket.held(),
            _ => self.written().map_or(0, |w| w.data.len() as u64),
        }
    }

    /// Whether this is an `AcceptEx` that makes the connection in `descriptor`.
    pub(super) fn accepts_into(&self, descriptor: u64) -> bool {
        matches!(self, Op::Socket(socket) if socket.accepts_into(descriptor))
    }

    /// Whether both use the same direction of the same pipe, so that the later one has to wait for the earlier one.
    pub(super) fn conflicts(&self, other: &Op) -> bool {
        let reads = self.read().zip(other.read()).is_some_and(|(a, b)| Arc::ptr_eq(&a.pipe, &b.pipe));
        let writes = self.written().zip(other.written()).is_some_and(|(a, b)| Arc::ptr_eq(&a.target, &b.target));
        let sockets = matches!((self, other), (Op::Socket(a), Op::Socket(b)) if a.conflicts(b));
        reads || writes || sockets
    }
}

impl Process {
    /// Does what can be done now: the status and the bytes if the operation is over.
    pub(super) fn advance(&mut self, op: &mut Op) -> Option<(u32, u32)> {
        match op {
            Op::Read(reading) => self.advance_read(reading),
            Op::Write(writing) => self.advance_write(writing),
            Op::Transact(writing, reading) => {
                if writing.done < writing.data.len() {
                    match self.advance_write(writing)? {
                        (0, _) if writing.done == writing.data.len() => {}
                        (0, _) => return Some((BROKEN, 0)),
                        failed => return Some(failed),
                    }
                }
                self.advance_read(reading)
            }
            Op::Connect(instance) => instance.is_claimed().then_some((0, 0)),
            // only under the process lock: a thread that waits without it takes it if it is free
            Op::Socket(socket) => {
                let mut result = None;
                self.with_own(|p| result = p.advance_socket(socket));
                result
            }
        }
    }

    fn advance_read(&mut self, reading: &Reading) -> Option<(u32, u32)> {
        let Reading { pipe, message, buffer, length } = reading;
        // the writers first: bytes written before the last close are still read
        let open = pipe.writers.load(Ordering::Acquire) != 0;
        if pipe.bytes.lock().is_empty() {
            return if open { None } else { Some((BROKEN, 0)) };
        }
        // a read of nothing waits for data too; of a message it leaves all of it
        if *length == 0 {
            let more = pipe.is_message() && message.load(Ordering::Relaxed);
            return Some((if more { OVERFLOW } else { 0 }, 0));
        }
        if !self.accessible(*buffer, *length as u64, true) {
            return Some((NO_ACCESS, 0));
        }
        let (data, more) = pipe.take(*length, message.load(Ordering::Relaxed));
        if data.is_empty() {
            return None; // another reader was faster
        }
        usercopy::write_slice(*buffer, &data);
        task::wake(key(&**pipe)); // room for a waiting writer
        Some((if more { OVERFLOW } else { 0 }, data.len() as u32))
    }

    fn advance_write(&mut self, writing: &mut Writing) -> Option<(u32, u32)> {
        let Writing { target, data, done } = writing;
        let message = target.is_message();
        while *done < data.len() {
            if target.readers.load(Ordering::Acquire) == 0 {
                return Some(if *done > 0 { (0, *done as u32) } else { (CLOSING, 0) });
            }
            if message {
                if !target.put_message(data) {
                    return None;
                }
                *done = data.len();
            } else {
                let mut bytes = target.bytes.lock();
                let room = PIPE_SIZE.saturating_sub(bytes.len()).min(data.len() - *done);
                if room == 0 {
                    return None;
                }
                bytes.extend(&data[*done..*done + room]);
                *done += room;
            }
            task::wake(key(&**target));
        }
        Some((0, *done as u32))
    }
}
