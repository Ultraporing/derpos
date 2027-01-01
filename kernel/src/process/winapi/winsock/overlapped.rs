//! Overlapped socket I/O: WSASend, WSARecv and their datagram forms with an `OVERLAPPED`, ReadFile and WriteFile on
//! a socket, and the operations behind `AcceptEx` and `ConnectEx` (extension.rs). They share the queue, the
//! completion ports and the routines of the other overlapped I/O (../overlapped.rs). An operation that cannot end at
//! once is tried again by whatever of the program runs, under the process lock and without ever waiting.
//!
//! A send to the network is over when its data is in the connection's buffer, from where the stack sends it.

use super::*;
use crate::process::sock::Stage;
use crate::process::winapi::ioops::{self, Op};
use crate::process::winapi::overlapped::{Call, IO_PENDING};

/// The most bytes one overlapped send takes.
const SEND: u64 = 1 << 20;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_PARTIAL: u32 = 0x8000;
const EAGAIN: i64 = -11;

// NTSTATUS values of sockets
const RESET: u32 = 0xC000_020D;
const REFUSED: u32 = 0xC000_0236;
const UNREACHABLE: u32 = 0xC000_023C;
const TIMED_OUT: u32 = 0xC000_00B5;

/// The status an operation ends with for an error of the sockets (a Linux error number, negative).
pub(super) fn status_of(error: i64) -> u32 {
    match error {
        -111 => REFUSED,
        -101 => UNREACHABLE,
        -110 => TIMED_OUT,
        -14 => ioops::NO_ACCESS,
        -13 => ioops::DENIED,
        -12 | -24 | -105 => ioops::INSUFFICIENT,
        _ => RESET,
    }
}

/// The Winsock error of a status (`WSAGetOverlappedResult`, completion routines of `WSARecv` and `WSASend`).
pub(in super::super) fn socket_error(status: u32) -> u32 {
    match status {
        0 => 0,
        ioops::CANCELLED => 995, // WSA_OPERATION_ABORTED
        RESET | ioops::BROKEN | ioops::CLOSING => 10054,
        REFUSED => 10061,
        UNREACHABLE => 10051,
        TIMED_OUT => WSAETIMEDOUT,
        ioops::OVERFLOW => WSAEMSGSIZE,
        ioops::NO_ACCESS => WSAEFAULT,
        ioops::DENIED => WSAEACCES,
        ioops::INSUFFICIENT => WSAENOBUFS,
        _ => WSAEINVAL,
    }
}

/// What waits to be done with a socket.
pub(in super::super) struct SocketOp {
    pub(super) descriptor: u64,
    pub(super) kind: Kind,
}

pub(super) enum Kind {
    Receive(Receive),
    /// A send on a connection to the network.
    Send(extension::Outgoing),
    /// `ConnectEx`: the connection, then its data.
    Connect(extension::Outgoing),
    Accept(extension::Accepting),
}

/// A receive: the program's buffers (address, length), the Linux flags, and where the sender and the `MSG_PARTIAL`
/// flag go (0: nowhere).
pub(super) struct Receive {
    pub(super) buffers: Vec<(u64, u64)>,
    pub(super) flags: u64,
    pub(super) from: u64,
    pub(super) from_size: u64,
    pub(super) flags_out: u64,
}

impl SocketOp {
    /// The data a send or `ConnectEx` still has to send.
    pub(in super::super) fn held(&self) -> u64 {
        match &self.kind {
            Kind::Send(out) | Kind::Connect(out) => out.data.len() as u64,
            _ => 0,
        }
    }

    /// Operations of one direction on one socket end in the order they were started in.
    pub(in super::super) fn conflicts(&self, other: &SocketOp) -> bool {
        // an AcceptEx that has its connection and waits for that client's data holds nobody else up
        if matches!(&self.kind, Kind::Accept(accept) if accept.accepted) {
            return false;
        }
        let kind = |k: &Kind| core::mem::discriminant(k);
        self.descriptor == other.descriptor && kind(&self.kind) == kind(&other.kind)
    }
}

impl SocketOp {
    pub(in super::super) fn accepts_into(&self, descriptor: u64) -> bool {
        matches!(&self.kind, Kind::Accept(accept) if accept.into == descriptor)
    }

    /// A handle became another one.
    pub(in super::super) fn moved(&mut self, from: u64, to: u64) {
        if self.descriptor == from {
            self.descriptor = to;
        }
        if let Kind::Accept(accept) = &mut self.kind
            && accept.into == from
        {
            accept.into = to;
        }
    }
}

impl Process {
    /// Does what can be done now of a socket operation: the status and the bytes if it is over. Only under the
    /// process lock.
    pub(in super::super) fn advance_socket(&mut self, op: &mut SocketOp) -> Option<(u32, u32)> {
        let descriptor = op.descriptor;
        if !self.is_inet_socket(descriptor) {
            return Some((ioops::CANCELLED, 0));
        }
        match &mut op.kind {
            Kind::Receive(receive) => self.advance_receive(descriptor, receive),
            Kind::Send(out) => self.advance_send(descriptor, out),
            Kind::Connect(out) => self.advance_connect(descriptor, out),
            Kind::Accept(accept) => self.advance_accept(descriptor, accept),
        }
    }

    fn advance_receive(&mut self, descriptor: u64, receive: &Receive) -> Option<(u32, u32)> {
        let room: u64 = receive.buffers.iter().map(|b| b.1).sum();
        // a receive of nothing on a connection waits for data and leaves it there
        if room == 0 && self.inet_stage(descriptor) == Stage::Connected {
            return (self.ready_for(descriptor, 1) & (1 | 0x10) != 0).then_some((0, 0));
        }
        match self.receive_inet(descriptor, &receive.buffers, receive.flags | MSG_DONTWAIT) {
            Ok((n, sender, cut)) => {
                if let Some(sender) = sender.filter(|_| receive.from != 0)
                    && self.put_address(receive.from, receive.from_size, sender).is_err()
                {
                    return Some((ioops::NO_ACCESS, 0));
                }
                self.store_dword(receive.flags_out, if cut { MSG_PARTIAL } else { 0 });
                self.winx.wsa.ready.received(descriptor);
                Some((if cut { ioops::OVERFLOW } else { 0 }, n as u32))
            }
            Err(EAGAIN) => None,
            Err(e) => Some((status_of(e), 0)),
        }
    }

    /// Starts an operation on a socket: Ok if it is over and went well, else the Winsock error (997 while it is
    /// under way). A failure that is found at once is told to nobody else.
    pub(super) fn start_socket(&mut self, call: &Call, mut op: Op) -> Result<(), u32> {
        self.begin_overlapped(call);
        match self.try_now(&mut op) {
            Some((status, bytes)) => {
                self.end_at_once(call, status, bytes);
                if status == 0 { Ok(()) } else { Err(socket_error(status)) }
            }
            None => match self.enqueue(call, op) {
                Ok(()) => Err(IO_PENDING),
                Err(_) => {
                    self.end_at_once(call, ioops::INSUFFICIENT, 0);
                    Err(WSAENOBUFS)
                }
            },
        }
    }

    /// The end of an operation in the call that started it, with the count for the program.
    pub(super) fn end_at_once(&mut self, call: &Call, status: u32, bytes: u32) {
        self.finish_overlapped(call, task::current_tid(), (status, bytes), true);
        if call.count != 0 {
            self.store_dword(call.count, bytes);
        }
    }

    /// Whether a new operation may use the OVERLAPPED, as a Winsock error.
    pub(super) fn may_start_socket(&mut self, call: &Call) -> Result<(), u32> {
        self.may_start(call).map_err(|error| match error {
            998 => WSAEFAULT,
            1450 => WSAENOBUFS,
            _ => WSAEINVAL,
        })
    }

    /// An overlapped receive on a socket.
    pub(super) fn receive_overlapped(&mut self, call: &Call, receive: Receive) -> Result<(), u32> {
        let descriptor = call.descriptor;
        self.may_start_socket(call)?;
        if matches!(self.inet_stage(descriptor), Stage::Idle | Stage::Listening) {
            return Err(10057); // WSAENOTCONN
        }
        if receive.buffers.iter().any(|&(at, n)| n != 0 && !self.accessible(at, n.min(SEND), true))
            || receive.from != 0 && !self.accessible(receive.from_size, 4, true)
        {
            return Err(WSAEFAULT);
        }
        self.winx.wsa.ready.received(descriptor);
        self.start_socket(call, Op::Socket(SocketOp { descriptor, kind: Kind::Receive(receive) }))
    }

    /// An overlapped send of the buffers, to the address `to` if given.
    pub(super) fn send_overlapped(
        &mut self,
        call: &Call,
        buffers: &[(u64, u64)],
        to: Option<Vec<u8>>,
    ) -> Result<(), u32> {
        let descriptor = call.descriptor;
        self.may_start_socket(call)?;
        let total = buffers.iter().fold(0u64, |sum, b| sum.saturating_add(b.1));
        if total > SEND {
            return Err(WSAENOBUFS);
        }
        let stage = self.inet_stage(descriptor);
        if matches!(stage, Stage::Idle | Stage::Listening) {
            return Err(10057); // WSAENOTCONN
        }
        let data = self.gather_all(buffers)?;
        // a loopback connection is a pipe, which may be full: the rest waits
        let pipe = self.file(descriptor).and_then(|f| f.pipe.clone()).filter(|e| !e.shut);
        if let Some(writing) = pipe.and_then(|end| end.target().cloned()) {
            let writing = ioops::Writing { target: writing, data, done: 0 };
            return self.start_socket(call, Op::Write(writing));
        }
        if self.inet_network_stream(descriptor) {
            let kind = Kind::Send(extension::Outgoing::new(data));
            return self.start_socket(call, Op::Socket(SocketOp { descriptor, kind }));
        }
        // a datagram: a call that fails leaves the OVERLAPPED as it was
        let length = data.len();
        let sent = self.send_all(descriptor, data, to.as_deref())?;
        self.begin_overlapped(call);
        self.end_at_once(call, 0, sent.min(length) as u32);
        Ok(())
    }

    /// The bytes of all the buffers (the total was checked).
    fn gather_all(&mut self, buffers: &[(u64, u64)]) -> Result<Vec<u8>, u32> {
        let mut data = Vec::new();
        for &(at, length) in buffers.iter().filter(|b| b.1 != 0) {
            if !self.accessible(at, length, false) {
                return Err(WSAEFAULT);
            }
            data.extend_from_slice(&usercopy::vec::<u8>(at, length as usize));
        }
        Ok(data)
    }

    /// Sends everything on the network, or a datagram: the bytes.
    pub(super) fn send_all(&mut self, descriptor: u64, data: Vec<u8>, to: Option<&[u8]>) -> Result<usize, u32> {
        let sent = self.blocking(&[descriptor], |p| {
            let sent = p.send_inet(descriptor, data, to, 0);
            p.still_open().map(|()| sent)
        })?;
        if sent < 0 { Err(wsa_error(sent)) } else { Ok(sent as usize) }
    }

    /// ReadFile and WriteFile (and the Ex forms) with an OVERLAPPED on a socket.
    pub(in super::super) fn socket_io(&mut self, write: bool, call: &Call, [buffer, length]: [u64; 2]) -> Done {
        let buffers = [(buffer, length)];
        let result = if write {
            self.send_overlapped(call, &buffers, None)
        } else {
            let receive = Receive { buffers: buffers.to_vec(), flags: 0, from: 0, from_size: 0, flags_out: 0 };
            self.receive_overlapped(call, receive)
        };
        match result {
            Ok(()) => Done::Return(1),
            Err(error) => self.overlapped_fail(error),
        }
    }

    /// `WSAGetOverlappedResult(socket, ov, &bytes, wait, &flags)`.
    fn socket_result(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        self.socket_of(a[0])?;
        let flags = self.stack_argument(rsp, 0);
        let [ov, count, wait] = [a[1], a[2], a[3] & 0xFFFF_FFFF];
        if !self.accessible(ov, self.overlapped_size(), false)
            || !self.accessible(count, 4, true)
            || !self.accessible(flags, 4, true)
        {
            return Err(WSAEFAULT);
        }
        let (status, bytes) = self.wait_for_overlapped(ov, wait != 0)?;
        self.store_dword(count, bytes);
        self.store_dword(flags, if status == ioops::OVERFLOW { MSG_PARTIAL } else { 0 });
        if status == 0 { Ok(1) } else { Err(socket_error(status)) }
    }

    /// The status and bytes of the operation of `ov`, waiting for it if asked to.
    fn wait_for_overlapped(&mut self, ov: u64, wait: bool) -> Result<(u32, u32), u32> {
        loop {
            self.poll_overlapped(true);
            if let Some(result) = self.overlapped_status(ov) {
                return Ok(result);
            }
            if !wait {
                return Err(996); // WSA_IO_INCOMPLETE
            }
            if self.interrupted() {
                return Err(995);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Result<u64, (u32, u64)>> {
    (name == "WSAGetOverlappedResult").then(|| p.socket_result(rsp, a).map_err(|e| (e, 0)))
}
