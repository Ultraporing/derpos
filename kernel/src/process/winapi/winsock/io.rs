//! The socket calls: making and closing, bind, connect, listen, accept, send, receive and the names of the ends.

use super::overlapped::Receive;
use super::*;
use crate::process::sock::Stage;
use crate::process::winapi::ioops;
use crate::process::winapi::overlapped::Call;

const EINPROGRESS: i64 = -115;

/// The most bytes one call moves, and the most `WSABUF`s of one call.
const CHUNK: u64 = 64 << 10;
const BUFFERS: u64 = 16;
/// The longest address a program may pass.
const ADDRESS: u64 = 128;
const MSG_OOB: u64 = 1;
const MSG_PEEK: u64 = 2;
const MSG_WAITALL: u64 = 8;
/// WSA_FLAG_OVERLAPPED and WSA_FLAG_NO_HANDLE_INHERIT
const OVERLAPPED_FLAG: u64 = 1;
const NO_INHERIT: u64 = 0x80;
/// The size of `WSAPROTOCOL_INFOW`, and the mark `WSADuplicateSocket` leaves in it.
const PROTOCOL_INFO: usize = 628;
const DUPLICATE: u32 = 0x5044_4B53;

type Answer = Result<u64, (u32, u64)>;

impl Process {
    /// The descriptor of a `SOCKET` value.
    pub(super) fn socket_of(&mut self, socket: u64) -> Result<u64, u32> {
        self.started()?;
        self.descriptor_of(socket).filter(|&d| self.is_inet_socket(d)).ok_or(WSAENOTSOCK)
    }

    /// The `SOCKET` of a fresh descriptor.
    fn hand_out(&mut self, descriptor: i64, inherit: bool, overlapped: bool) -> Result<u64, u32> {
        if descriptor < 0 {
            return Err(wsa_error(descriptor));
        }
        let descriptor = descriptor as u64;
        self.winx.wsa.ready.forget(descriptor);
        self.set_inherit(descriptor, inherit);
        self.set_overlapped(descriptor, overlapped);
        Ok(descriptor + HANDLE_BASE)
    }

    /// A `struct sockaddr` of the program as the kernel's: only IPv6 has another number.
    pub(super) fn address_at(&mut self, address: u64, length: u64) -> Result<Vec<u8>, u32> {
        let length = length as u32 as u64;
        if !(2..=ADDRESS).contains(&length) || !self.accessible(address, length, false) {
            return Err(WSAEFAULT);
        }
        let mut raw = usercopy::vec::<u8>(address, length as usize);
        if raw[0] == KERNEL_INET6 {
            return Err(WSAEAFNOSUPPORT);
        }
        if raw[0] == AF_INET6 as u8 && raw[1] == 0 {
            raw[0] = KERNEL_INET6;
        }
        Ok(raw)
    }

    /// Writes an address into the program's buffer, whose size is the `int` at `length`.
    pub(super) fn put_address(&mut self, address: u64, length: u64, mut raw: Vec<u8>) -> Result<(), u32> {
        if raw.first() == Some(&KERNEL_INET6) {
            raw[0] = AF_INET6 as u8;
        }
        if !self.accessible(length, 4, true) || (self.peek32(length) as i32) < raw.len() as i32 {
            return Err(WSAEFAULT);
        }
        self.copy_out(address, &raw).map_err(|_| WSAEFAULT)?;
        self.store_dword(length, raw.len() as u32);
        Ok(())
    }

    /// The bytes of the buffers after the first `skip` (at most `CHUNK`).
    fn gather_buffers(&mut self, buffers: &[(u64, u64)], mut skip: u64) -> Result<Vec<u8>, u32> {
        let mut data = Vec::new();
        for &(at, length) in buffers {
            let passed = skip.min(length);
            skip -= passed;
            let (at, length) = (at.saturating_add(passed), length - passed);
            let n = length.min(CHUNK - data.len() as u64);
            if n != 0 {
                if !self.accessible(at, n, false) {
                    return Err(WSAEFAULT);
                }
                data.extend_from_slice(&usercopy::vec::<u8>(at, n as usize));
            }
        }
        Ok(data)
    }

    /// `WSABUF[count]`: a length, then the pointer.
    fn wsa_buffers(&mut self, array: u64, count: u64) -> Result<Vec<(u64, u64)>, u32> {
        let count = count as u32 as u64;
        let size = 2 * self.ptr_size();
        if count == 0 || count > BUFFERS {
            return Err(WSAEINVAL);
        }
        if !self.accessible(array, count * size, false) {
            return Err(WSAEFAULT);
        }
        Ok((0..count)
            .map(|i| {
                let length = u64::from(self.peek32(array + i * size));
                (self.pointer_at(array + i * size + size / 2), length)
            })
            .collect())
    }

    /// Sends the buffers, to the address at `to` if given: the bytes sent.
    pub(super) fn transmit(
        &mut self,
        socket: u64,
        buffers: &[(u64, u64)],
        flags: u64,
        to: u64,
        size: u64,
    ) -> Result<u64, u32> {
        let descriptor = self.socket_of(socket)?;
        if flags & MSG_OOB != 0 {
            return Err(WSAEOPNOTSUPP);
        }
        let to = if to == 0 { None } else { Some(self.address_at(to, size)?) };
        // a blocking stream socket sends everything, piece by piece
        let whole =
            self.inet_stage(descriptor) != Stage::Datagram && !self.file(descriptor).is_some_and(|f| f.nonblock());
        let total = buffers.iter().fold(0u64, |sum, b| sum.saturating_add(b.1));
        self.blocking(&[descriptor], |p| {
            let mut done = 0;
            loop {
                let data = p.gather_buffers(buffers, done)?;
                let piece = data.len();
                let sent = p.send_inet(descriptor, data, to.as_deref(), 0);
                // the number may be another object's by now: nothing more goes to it
                p.still_open()?;
                if sent == -11 {
                    p.winx.wsa.ready.would_block(descriptor);
                }
                if sent < 0 {
                    return if done > 0 { Ok(done) } else { Err(wsa_error(sent)) };
                }
                done += sent as u64;
                if !whole || piece == 0 || sent == 0 || done >= total {
                    return Ok(done);
                }
            }
        })
    }

    /// Receives into the buffers: the bytes, and whether a datagram did not fit. The sender goes to `from`.
    fn receive(
        &mut self,
        socket: u64,
        buffers: &[(u64, u64)],
        flags: u64,
        from: u64,
        size: u64,
    ) -> Result<(u64, bool), u32> {
        let descriptor = self.socket_of(socket)?;
        if flags & !(MSG_PEEK | MSG_WAITALL) != 0 {
            return Err(WSAEOPNOTSUPP);
        }
        let ours = flags & MSG_PEEK | if flags & MSG_WAITALL != 0 { 0x100 } else { 0 };
        if buffers.iter().any(|&(at, n)| n != 0 && !self.accessible(at, n.min(CHUNK), true))
            || from != 0 && !self.accessible(size, 4, true)
        {
            return Err(WSAEFAULT);
        }
        self.winx.wsa.ready.received(descriptor);
        let blocking = !self.file(descriptor).is_some_and(|f| f.nonblock());
        match self.blocking(&[descriptor], |p| p.receive_inet(descriptor, buffers, ours)) {
            Ok((n, sender, cut)) => {
                if let Some(sender) = sender.filter(|_| from != 0) {
                    self.put_address(from, size, sender)?;
                }
                Ok((n as u64, cut))
            }
            // a blocking socket only gives up after SO_RCVTIMEO
            Err(-11) if blocking => Err(WSAETIMEDOUT),
            Err(e) => Err(wsa_error(e)),
        }
    }

    fn make(&mut self, family: u64, kind: u64, protocol: u64, inherit: bool, overlapped: bool) -> Result<u64, u32> {
        self.started()?;
        let v6 = match family as u32 as u64 {
            AF_INET => false,
            AF_INET6 => true,
            _ => return Err(WSAEAFNOSUPPORT),
        };
        let udp = match (kind as u32, protocol as u32) {
            (1, 0 | 6) => false,
            (2, 0 | 17) => true,
            _ => return Err(WSAEPROTONOSUPPORT),
        };
        let descriptor = self.open_inet(v6, udp);
        self.hand_out(descriptor, inherit, overlapped)
    }

    /// `WSASocket(family, type, protocol, &info, group, flags)`: with `info`, another number for a socket that
    /// `WSADuplicateSocket` named (in this program only).
    fn wsa_socket(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        let flags = self.stack_argument(rsp, 1);
        let inherit = flags & NO_INHERIT == 0;
        if a[3] == 0 {
            return self.make(a[0], a[1], a[2], inherit, flags & OVERLAPPED_FLAG != 0);
        }
        self.started()?;
        let [mark, number] = [20, 24].map(|at| a[3].checked_add(at).ok_or(WSAEFAULT));
        if self.peek32(mark?) != DUPLICATE {
            return Err(WSAEINVAL);
        }
        let socket = u64::from(self.peek32(number?));
        self.socket_of(socket)?;
        let copy = self.duplicate_handle(socket, inherit, false).ok_or(WSAEMFILE)?;
        Ok(copy)
    }

    fn duplicate_socket(&mut self, a: [u64; 4], wide: bool) -> Result<u64, u32> {
        self.socket_of(a[0])?;
        if a[1] as u32 != self.id {
            return Err(WSAEOPNOTSUPP);
        }
        let mut info = [0u8; PROTOCOL_INFO];
        info[20..24].copy_from_slice(&DUPLICATE.to_le_bytes());
        info[24..28].copy_from_slice(&(a[0] as u32).to_le_bytes());
        // WSAPROTOCOL_INFOA ends in 256 characters of one byte, not two
        let length = if wide { PROTOCOL_INFO } else { PROTOCOL_INFO - 256 };
        self.copy_out(a[2], &info[..length]).map_err(|_| WSAEFAULT)?;
        Ok(0)
    }

    fn accept_socket(&mut self, socket: u64, address: u64, length: u64) -> Result<u64, u32> {
        let listener = self.socket_of(socket)?;
        if self.inet_stage(listener) != Stage::Listening {
            return Err(WSAEINVAL);
        }
        if address != 0 && !self.accessible(length, 4, true) {
            return Err(WSAEFAULT);
        }
        self.winx.wsa.ready.accepted(listener);
        let descriptor = self.blocking(&[listener], |p| {
            let descriptor = p.accept_inet(listener);
            // a connection that came for a listener closed meanwhile is dropped
            p.still_open().inspect_err(|_| {
                if descriptor >= 0 {
                    p.drop_socket(descriptor as u64);
                }
            })?;
            Ok::<_, u32>(descriptor)
        })?;
        let overlapped = self.is_overlapped(listener);
        let new = self.hand_out(descriptor, true, overlapped)?;
        let descriptor = descriptor as u64;
        // the new socket has the listener's event selection
        self.winx.wsa.ready.inherit(listener, descriptor, new);
        if address != 0 {
            let peer = self.inet_name(descriptor, true).unwrap_or_default();
            if let Err(e) = self.put_address(address, length, peer) {
                self.drop_socket(descriptor);
                return Err(e);
            }
        }
        Ok(new)
    }

    fn connect_socket(&mut self, socket: u64, address: u64, length: u64) -> Result<u64, u32> {
        let descriptor = self.unreserved(socket)?;
        let raw = self.address_at(address, length)?;
        if self.inet_connecting(descriptor) {
            return Err(10037); // WSAEALREADY
        }
        let nonblock = self.file(descriptor).is_some_and(|f| f.nonblock());
        let stream = self.inet_stage(descriptor) != Stage::Datagram;
        self.winx.wsa.ready.connecting(descriptor);
        let result = self.blocking(&[descriptor], |p| {
            let result = p.connect_inet(descriptor, &raw);
            p.still_open().map(|()| result)
        })?;
        match result {
            // one that does not wait hears of the end later, also over loopback
            0 if nonblock && stream => Err(WSAEWOULDBLOCK),
            0 => Ok(0),
            EINPROGRESS => Err(WSAEWOULDBLOCK),
            // every connection the program may have is taken
            -11 if self.inet_stage(descriptor) == Stage::Idle => Err(WSAENOBUFS),
            // refused, no answer, unreachable
            e @ (-111 | -110 | -101) if nonblock && stream => {
                self.inet_set_failure(descriptor, e);
                Err(WSAEWOULDBLOCK)
            }
            e => Err(wsa_error(e)),
        }
    }

    fn close_socket(&mut self, socket: u64) -> Result<u64, u32> {
        let descriptor = self.socket_of(socket)?;
        self.drop_socket(descriptor);
        Ok(0)
    }

    /// Closes a socket: who waits for it in another thread gives up, and it leaves its events and completion port.
    fn drop_socket(&mut self, descriptor: u64) {
        self.winx.wsa.cancel(descriptor);
        self.winx.wsa.ready.forget(descriptor);
        self.overlapped_closed(descriptor);
        self.close(descriptor);
        self.reap_sockets();
    }

    /// The last `WSACleanup`: every socket the program has is closed.
    pub(super) fn drop_all_sockets(&mut self) {
        for descriptor in 3..3 + self.files.len() as u64 {
            if self.is_inet_socket(descriptor) {
                self.drop_socket(descriptor);
            }
        }
    }

    fn end_name(&mut self, a: [u64; 4], peer: bool) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        if peer && self.inet_stage(descriptor) == Stage::Idle {
            return Err(10057); // WSAENOTCONN
        }
        let name = self.inet_name(descriptor, peer).ok_or(10057u32)?;
        self.put_address(a[1], a[2], name).map(|()| 0)
    }

    /// WSASend, WSARecv and their datagram forms: several buffers, and with an OVERLAPPED the call may return
    /// before the data is moved (overlapped.rs).
    fn many(&mut self, rsp: u64, name: &str, a: [u64; 4]) -> Result<u64, u32> {
        let [flags, fifth, sixth] = [0, 1, 2].map(|i| self.stack_argument(rsp, i));
        let datagram = name.ends_with("To") || name.ends_with("From");
        // the addressed forms have the address and its length before the OVERLAPPED
        let (ov, routine) =
            if datagram { (self.stack_argument(rsp, 3), self.stack_argument(rsp, 4)) } else { (fifth, sixth) };
        let (address, size) = if datagram { (fifth, sixth) } else { (0, 0) };
        let buffers = self.wsa_buffers(a[1], a[2])?;
        let count = a[3];
        if (count != 0 || ov == 0) && !self.accessible(count, 4, true) {
            return Err(WSAEFAULT);
        }
        let send = name.starts_with("WSASend");
        // the flags of a receive are given by address
        if !send && !self.accessible(flags, 4, true) {
            return Err(WSAEFAULT);
        }
        let descriptor = self.socket_of(a[0])?;
        let value = if send { flags & 0xFFFF_FFFF } else { u64::from(self.peek32(flags)) };
        let call = Call { descriptor, ov, count, routine, wsa: true };
        if ov != 0 && self.is_overlapped(descriptor) {
            if value & !(MSG_PEEK | if send { 0 } else { MSG_WAITALL }) != 0 {
                return Err(WSAEOPNOTSUPP);
            }
            if send {
                let to = if address == 0 { None } else { Some(self.address_at(address, size)?) };
                return self.send_overlapped(&call, &buffers, to).map(|()| 0);
            }
            let receive =
                Receive { buffers, flags: value & MSG_PEEK, from: address, from_size: size, flags_out: flags };
            return self.receive_overlapped(&call, receive).map(|()| 0);
        }
        // a socket that is not for overlapped use does the call at once, and then says so in the OVERLAPPED; one
        // that fails leaves it as it was
        if ov != 0 {
            self.may_start_socket(&call)?;
        }
        let (n, cut) = if send {
            (self.transmit(a[0], &buffers, value, address, size)?, false)
        } else {
            self.receive(a[0], &buffers, value, address, size)?
        };
        if !send {
            self.store_dword(flags, if cut { 0x8000 } else { 0 }); // MSG_PARTIAL
        }
        if ov != 0 {
            self.begin_overlapped(&call);
            self.end_at_once(&call, if cut { ioops::OVERFLOW } else { 0 }, n as u32);
        } else {
            self.store_dword(count, n as u32);
        }
        if cut { Err(WSAEMSGSIZE) } else { Ok(0) }
    }

    /// The socket, unless a waiting `AcceptEx` has it for its connection.
    fn unreserved(&mut self, handle: u64) -> Result<u64, u32> {
        let descriptor = self.socket_of(handle)?;
        if self.accept_reserved(descriptor) { Err(WSAEINVAL) } else { Ok(descriptor) }
    }

    fn one(&mut self, rsp: u64, name: &str, a: [u64; 4]) -> Result<u64, u32> {
        let length = a[2] as u32 as i32;
        if length < 0 {
            return Err(WSAEFAULT);
        }
        let buffers = [(a[1], length as u64)];
        let flags = a[3] & 0xFFFF_FFFF;
        let addressed = name.ends_with("to") || name.ends_with("from");
        let [to, size] = if addressed { [0, 1].map(|i| self.stack_argument(rsp, i)) } else { [0, 0] };
        if name.starts_with("send") {
            return self.transmit(a[0], &buffers, flags, to, size);
        }
        let (n, cut) = self.receive(a[0], &buffers, flags, to, size)?;
        if cut { Err(WSAEMSGSIZE) } else { Ok(n) }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Answer> {
    let failed = |value: u64| move |error: u32| (error, value);
    let zero = |result: i64| if result < 0 { Err(wsa_error(result)) } else { Ok(0) };
    Some(match name {
        "socket" => p.make(a[0], a[1], a[2], true, true).map_err(failed(INVALID_SOCKET)),
        "WSASocketA" | "WSASocketW" => p.wsa_socket(rsp, a).map_err(failed(INVALID_SOCKET)),
        "WSADuplicateSocketA" | "WSADuplicateSocketW" => {
            p.duplicate_socket(a, name.ends_with('W')).map_err(failed(SOCKET_ERROR))
        }
        "closesocket" => p.close_socket(a[0]).map_err(failed(SOCKET_ERROR)),
        "bind" => p
            .unreserved(a[0])
            .and_then(|d| p.address_at(a[1], a[2]).and_then(|raw| zero(p.bind_inet(d, &raw))))
            .map_err(failed(SOCKET_ERROR)),
        // WSAConnect's further arguments are for data sent along, which TCP does not have
        "connect" | "WSAConnect" => p.connect_socket(a[0], a[1], a[2]).map_err(failed(SOCKET_ERROR)),
        "listen" => p
            .unreserved(a[0])
            .and_then(|d| zero(p.listen_inet(d, (a[1] as u32 as i32).max(1) as u64)))
            .map_err(failed(SOCKET_ERROR)),
        // a condition function is not called
        "WSAAccept" if a[3] != 0 => Err((WSAEOPNOTSUPP, INVALID_SOCKET)),
        "accept" | "WSAAccept" => p.accept_socket(a[0], a[1], a[2]).map_err(failed(INVALID_SOCKET)),
        "send" | "sendto" | "recv" | "recvfrom" => p.one(rsp, name, a).map_err(failed(SOCKET_ERROR)),
        "WSASend" | "WSASendTo" | "WSARecv" | "WSARecvFrom" => p.many(rsp, name, a).map_err(failed(SOCKET_ERROR)),
        "shutdown" => p
            .socket_of(a[0])
            // SD_RECEIVE, SD_SEND, SD_BOTH are Linux' 0, 1, 2
            .and_then(|d| zero(p.shutdown_inet(d, a[1] & 0xFFFF_FFFF)))
            .map_err(failed(SOCKET_ERROR)),
        "getsockname" => p.end_name(a, false).map_err(failed(SOCKET_ERROR)),
        "getpeername" => p.end_name(a, true).map_err(failed(SOCKET_ERROR)),
        _ => return None,
    })
}
