//! The extensions of Microsoft's provider (`mswsock`): AcceptEx, GetAcceptExSockaddrs, ConnectEx and DisconnectEx,
//! imported or asked for with `WSAIoctl(SIO_GET_EXTENSION_FUNCTION_POINTER)`. TransmitFile, WSARecvMsg and
//! WSASendMsg are not there: asking for them fails.
//!
//! The addresses AcceptEx puts behind the received data are, for both ends, a 4 byte length and the `sockaddr`.

use super::overlapped::{Kind, SocketOp, status_of};
use super::*;
use crate::process::sock::{Stage, TcpOut};
use crate::process::winapi::ioops::{self, Op};
use crate::process::winapi::overlapped::Call;

const SIO_GET_EXTENSION_FUNCTION_POINTER: u32 = 0xC800_0006;
/// The GUIDs of the functions, as the bytes lie in memory.
const FUNCTIONS: [([u8; 16], &str); 4] = [
    (guid(0xB536_7DF1, 0xCBAC, 0x11CF, [0x95, 0xCA, 0, 0x80, 0x5F, 0x48, 0xA1, 0x92]), "AcceptEx"),
    (guid(0xB536_7DF2, 0xCBAC, 0x11CF, [0x95, 0xCA, 0, 0x80, 0x5F, 0x48, 0xA1, 0x92]), "GetAcceptExSockaddrs"),
    (guid(0x25A2_07B9, 0xDDF3, 0x4660, [0x8E, 0xE9, 0x76, 0xE5, 0x8C, 0x74, 0x06, 0x3E]), "ConnectEx"),
    (guid(0x7FDA_2E11, 0x8630, 0x436F, [0xA0, 0x31, 0xF5, 0x36, 0xA6, 0xEE, 0xC1, 0x57]), "DisconnectEx"),
];
const TF_REUSE_SOCKET: u64 = 2;
/// The room behind an address that AcceptEx asks for.
const PADDING: u64 = 16;
/// The most data AcceptEx waits for and ConnectEx sends.
const DATA: u64 = 1 << 20;
const MSG_DONTWAIT: u64 = 0x40;
/// What `ConnectEx` hands to the socket at once.
const CHUNK: usize = 1 << 16;
const EAGAIN: i64 = -11;

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// What a send or a `ConnectEx` still has to send.
pub(super) struct Outgoing {
    pub(super) data: Vec<u8>,
    sent: usize,
    /// The send on a network connection, once it has begun.
    tcp: Option<TcpOut>,
}

impl Outgoing {
    pub(super) fn new(data: Vec<u8>) -> Self {
        Outgoing { data, sent: 0, tcp: None }
    }
}

/// An `AcceptEx`: the socket that becomes the connection, the program's buffer and the sizes of its three parts.
pub(super) struct Accepting {
    pub(super) into: u64,
    buffer: u64,
    receive: u64,
    local: u64,
    remote: u64,
    /// The connection is there; its first data is waited for.
    pub(super) accepted: bool,
}

impl Process {
    /// Ends once the connection is there and the data is sent: a `ConnectEx` never waits, also when nobody reads yet.
    pub(super) fn advance_connect(&mut self, descriptor: u64, out: &mut Outgoing) -> Option<(u32, u32)> {
        if self.inet_connecting(descriptor) {
            return None;
        }
        match self.inet_failure(descriptor) {
            0 if self.inet_stage(descriptor) == Stage::Connected => {}
            0 => return Some((status_of(-104), 0)),
            error => {
                self.socket_error(descriptor); // told by the completion, not by SO_ERROR as well
                return Some((status_of(error), 0));
            }
        }
        self.advance_send(descriptor, out)
    }

    /// Sends what the connection takes now: to the network as its window allows, over loopback piece by piece.
    pub(super) fn advance_send(&mut self, descriptor: u64, out: &mut Outgoing) -> Option<(u32, u32)> {
        if out.data.is_empty() {
            return Some((0, 0));
        }
        if self.inet_network_stream(descriptor) {
            return match self.tcp_out(descriptor, &out.data, &mut out.tcp)? {
                n if n < 0 => Some((status_of(n), 0)),
                n => Some((0, n as u32)),
            };
        }
        while out.sent < out.data.len() {
            let end = out.data.len().min(out.sent + CHUNK);
            let piece = out.data[out.sent..end].to_vec();
            match self.send_inet(descriptor, piece, None, MSG_DONTWAIT) {
                EAGAIN => return None,
                n if n <= 0 => return Some((status_of(if n == 0 { -104 } else { n }), out.sent as u32)),
                n => out.sent += n as usize,
            }
        }
        Some((0, out.sent as u32))
    }

    /// Stores an end's address in its part of the buffer of `AcceptEx`.
    fn put_end(&mut self, at: u64, room: u64, mut raw: Vec<u8>) -> bool {
        if raw.first() == Some(&KERNEL_INET6) {
            raw[0] = AF_INET6 as u8;
        }
        let mut part = (raw.len() as u32).to_le_bytes().to_vec();
        part.extend_from_slice(&raw);
        part.len() as u64 <= room && self.copy_out(at, &part).is_ok()
    }

    pub(super) fn advance_accept(&mut self, listener: u64, accept: &mut Accepting) -> Option<(u32, u32)> {
        let Accepting { into, buffer, receive, local, remote, .. } = *accept;
        if !self.is_inet_socket(into) {
            return Some((ioops::CANCELLED, 0));
        }
        if !accept.accepted {
            match self.accept_into(listener, into) {
                0 => {}
                EAGAIN => return None,
                error => return Some((status_of(error), 0)),
            }
            accept.accepted = true;
            self.winx.wsa.ready.accepted(listener);
            let [here, there] = [false, true].map(|peer| self.inet_name(into, peer).unwrap_or_default());
            let at = buffer + receive;
            if !self.put_end(at, local, here) || !self.put_end(at + local, remote, there) {
                return Some((ioops::NO_ACCESS, 0));
            }
        }
        if receive == 0 {
            return Some((0, 0));
        }
        match self.receive_inet(into, &[(buffer, receive)], MSG_DONTWAIT) {
            Ok((n, ..)) => Some((0, n as u32)),
            Err(EAGAIN) => None,
            Err(e) => Some((status_of(e), 0)),
        }
    }

    /// `AcceptEx(listener, socket, buffer, receive, local, remote, &received, ov)`.
    fn accept_ex(&mut self, rsp: u64, a: [u64; 4]) -> Result<(), u32> {
        let [local, remote, count, ov] = [0, 1, 2, 3].map(|i| self.stack_argument(rsp, i));
        let [local, remote, receive] = [local, remote, a[3]].map(|v| v & 0xFFFF_FFFF);
        let listener = self.socket_of(a[0])?;
        let into = self.socket_of(a[1])?;
        if self.inet_stage(listener) != Stage::Listening
            || !self.inet_unused(into, listener)
            || self.accept_reserved(into)
        {
            return Err(WSAEINVAL);
        }
        if local < PADDING + 16 || remote < PADDING + 16 || receive > DATA || local > 256 || remote > 256 {
            return Err(WSAEINVAL);
        }
        if ov == 0 || !self.accessible(a[2], receive + local + remote, true) {
            return Err(WSAEFAULT);
        }
        let call = Call { descriptor: listener, ov, count, routine: 0, wsa: true };
        self.may_start_socket(&call)?;
        let accept = Accepting { into, buffer: a[2], receive, local, remote, accepted: false };
        self.start_socket(&call, Op::Socket(SocketOp { descriptor: listener, kind: Kind::Accept(accept) }))
    }

    /// `GetAcceptExSockaddrs(buffer, receive, local, remote, &local, &length, &remote, &length)`.
    fn accept_addresses(&mut self, rsp: u64, a: [u64; 4]) {
        let [buffer, receive, local, remote] = a;
        let [receive, local, remote] = [receive, local, remote].map(|v| v & 0xFFFF_FFFF);
        let outs = [0, 1, 2, 3].map(|i| self.stack_argument(rsp, i));
        let parts = [(buffer.wrapping_add(receive), local), (buffer.wrapping_add(receive + local), remote)];
        for (i, (at, room)) in parts.into_iter().enumerate() {
            let (address, length) = (outs[2 * i], outs[2 * i + 1]);
            if room < 4 || !self.accessible(at, room.min(256), false) {
                continue;
            }
            let found = u64::from(self.peek32(at)).min(room - 4) as u32;
            let pointer = self.program_pointer(at + 4);
            self.put_value(address, pointer);
            self.store_dword(length, found);
        }
    }

    /// `ConnectEx(socket, &address, length, data, size, &sent, ov)`: the socket is bound already.
    fn connect_ex(&mut self, rsp: u64, a: [u64; 4]) -> Result<(), u32> {
        let [size, count, ov] = [0, 1, 2].map(|i| self.stack_argument(rsp, i));
        let size = size & 0xFFFF_FFFF;
        let descriptor = self.socket_of(a[0])?;
        if self.accept_reserved(descriptor) {
            return Err(WSAEINVAL);
        }
        if self.inet_stage(descriptor) == Stage::Connected {
            return Err(10056); // WSAEISCONN
        }
        if self.inet_stage(descriptor) != Stage::Idle || !self.inet_bound(descriptor) || size > DATA {
            return Err(WSAEINVAL);
        }
        let address = self.address_at(a[1], a[2])?;
        let data = if a[3] == 0 || size == 0 {
            Vec::new()
        } else if self.accessible(a[3], size, false) {
            usercopy::vec::<u8>(a[3], size as usize)
        } else {
            return Err(WSAEFAULT);
        };
        if ov == 0 {
            return Err(WSAEFAULT);
        }
        let call = Call { descriptor, ov, count, routine: 0, wsa: true };
        self.may_start_socket(&call)?;
        // never waits here, whatever the socket's mode is
        let nonblock = self.file(descriptor).is_some_and(|f| f.nonblock());
        if let Some(file) = self.file(descriptor) {
            file.set_nonblock(true);
        }
        self.winx.wsa.ready.connecting(descriptor);
        let result = self.connect_inet(descriptor, &address);
        if let Some(file) = self.file(descriptor) {
            file.set_nonblock(nonblock);
        }
        match result {
            0 | -115 => {}
            -11 => return Err(WSAENOBUFS),
            error => self.inet_set_failure(descriptor, error),
        }
        let kind = Kind::Connect(Outgoing::new(data));
        self.start_socket(&call, Op::Socket(SocketOp { descriptor, kind }))
    }

    /// `DisconnectEx(socket, ov, flags, 0)`.
    fn disconnect_ex(&mut self, a: [u64; 4]) -> Result<(), u32> {
        let descriptor = self.socket_of(a[0])?;
        let flags = a[2] & 0xFFFF_FFFF;
        if flags & !TF_REUSE_SOCKET != 0 {
            return Err(WSAEINVAL);
        }
        if self.inet_stage(descriptor) != Stage::Connected {
            return Err(10057); // WSAENOTCONN
        }
        let call = Call { descriptor, ov: a[1], count: 0, routine: 0, wsa: true };
        if call.ov != 0 {
            self.may_start_socket(&call)?;
        }
        self.shutdown_inet(descriptor, 2);
        if flags & TF_REUSE_SOCKET != 0 {
            self.winx.wsa.ready.forget(descriptor);
            self.recycle_inet(descriptor);
        }
        if call.ov != 0 {
            self.begin_overlapped(&call);
            self.end_at_once(&call, 0, 0);
        }
        Ok(())
    }

    /// `WSAIoctl(SIO_GET_EXTENSION_FUNCTION_POINTER)`: the address of the function the GUID names.
    pub(super) fn extension_pointer(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        let [output, size, returned] = [0, 1, 2].map(|i| self.stack_argument(rsp, i));
        if a[3] & 0xFFFF_FFFF != 16 || !self.accessible(a[2], 16, false) {
            return Err(WSAEFAULT);
        }
        let asked = usercopy::vec::<u8>(a[2], 16);
        let found = FUNCTIONS.iter().find(|f| f.0 == asked[..]).ok_or(WSAEINVAL)?.1;
        let pointer = if self.narrow() {
            crate::process::win32::function_stub("mswsock", found).map(u64::from)
        } else {
            self.stub_for(found).ok()
        };
        let pointer = pointer.ok_or(WSAEOPNOTSUPP)?;
        let width = self.ptr_size();
        if size & 0xFFFF_FFFF < width || !self.put_value(output, pointer) {
            return Err(WSAEFAULT);
        }
        self.store_dword(returned, width as u32);
        Ok(0)
    }

    pub(super) fn is_extension_query(command: u32) -> bool {
        command == SIO_GET_EXTENSION_FUNCTION_POINTER
    }
}

/// These return TRUE or FALSE, with the error in `WSAGetLastError`.
pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Result<u64, (u32, u64)>> {
    let result = match name {
        "AcceptEx" => p.accept_ex(rsp, a),
        "ConnectEx" => p.connect_ex(rsp, a),
        "DisconnectEx" => p.disconnect_ex(a),
        "GetAcceptExSockaddrs" => {
            p.accept_addresses(rsp, a);
            return Some(Ok(0));
        }
        _ => return None,
    };
    Some(result.map(|()| 1).map_err(|e| (e, 0)))
}
