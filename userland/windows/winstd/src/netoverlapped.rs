//! Overlapped I/O with events, completion routines and completion ports, AcceptEx and ConnectEx, and pointers and
//! requests that are hostile (#312).

use crate::netapi::*;
use std::ptr::{null, null_mut};

pub(crate) unsafe fn result(socket: usize, ov: &mut Overlapped, wait: bool) -> (bool, u32, i32) {
    let (mut bytes, mut flags) = (0, 0);
    let ok = unsafe { WSAGetOverlappedResult(socket, ov, &mut bytes, wait.into(), &mut flags) } != 0;
    (ok, bytes, if ok { 0 } else { unsafe { WSAGetLastError() } })
}

unsafe fn with_events() -> bool {
    unsafe {
        let (client, peer) = pair();
        let event = WSACreateEvent();
        let mut ov = Overlapped { event, ..NOTHING };
        let (mut first, mut second) = ([0u8; 2], [0u8; 8]);
        let into = [Buffer { length: 2, at: first.as_mut_ptr() }, Buffer { length: 8, at: second.as_mut_ptr() }];
        let (mut flags, mut n) = (0, 0);
        let mut ok =
            WSARecv(peer, into.as_ptr(), 2, &mut n, &mut flags, &mut ov, None) == -1 && WSAGetLastError() == PENDING;
        ok &= step(line!(), WaitForSingleObject(event, 0) == 0x102 && result(peer, &mut ov, false) == (false, 0, 996));
        let mut sent = NOTHING;
        let mut data = *b"hello";
        let out = Buffer { length: 5, at: data.as_mut_ptr() };
        ok &= step(line!(), WSASend(client, &out, 1, &mut n, 0, &mut sent, None) == 0 && n == 5);
        ok &= step(line!(), WaitForSingleObject(event, 5000) == 0 && result(peer, &mut ov, false) == (true, 5, 0));
        ok &= step(line!(), &first == b"he" && &second[..3] == b"llo");
        // ReadFile on the socket, then cancelled, then ended by closesocket
        let mut bytes = [0u8; 8];
        ok &= step(line!(), ReadFile(peer, bytes.as_mut_ptr(), 8, null_mut(), &mut ov) == 0 && GetLastError() == 997);
        ok &= step(line!(), CancelIoEx(peer, &mut ov) != 0 && result(peer, &mut ov, true) == (false, 0, 995));
        ok &= step(line!(), CancelIoEx(peer, &mut ov) == 0 && GetLastError() == 1168);
        let into = Buffer { length: 8, at: bytes.as_mut_ptr() };
        flags = 0;
        ok &= step(line!(), WSARecv(peer, &into, 1, null_mut(), &mut flags, &mut ov, None) == -1);
        closesocket(peer);
        ok &= step(line!(), WaitForSingleObject(event, 5000) == 0 && ov.internal as u32 == 0xC000_0120);
        closesocket(client);
        ok &= step(line!(), datagrams(event));
        WSACloseEvent(event);
        ok
    }
}

/// `WSARecvFrom` that waits, with the sender's address written when it ends; a datagram too long for the buffer.
unsafe fn datagrams(event: usize) -> bool {
    unsafe {
        let (udp, other) = (socket(2, 2, 17), socket(2, 2, 17));
        let (mut here, mut length) = (address([127, 0, 0, 1], 0), 16);
        bind(udp, here.as_ptr(), 16);
        getsockname(udp, here.as_mut_ptr(), &mut length);
        let mut bytes = [0u8; 4];
        let into = Buffer { length: 4, at: bytes.as_mut_ptr() };
        let (mut flags, mut from) = (0, [0u8; 16]);
        let mut ov = Overlapped { event, ..NOTHING };
        let mut ok = WSARecvFrom(udp, &into, 1, null_mut(), &mut flags, from.as_mut_ptr(), &mut length, &mut ov, None)
            == -1
            && WSAGetLastError() == PENDING;
        sendto(other, b"datagram".as_ptr(), 8, 0, here.as_ptr(), 16);
        ok &= step(line!(), result(udp, &mut ov, true) == (false, 4, 10040) && &bytes == b"data");
        ok &= step(line!(), from[0] == 2 && from[4] == 127);
        closesocket(udp);
        closesocket(other);
        ok
    }
}

thread_local! {
    /// What the completion routines were told; they run in the thread that waits alertably.
    static ROUTINES: std::cell::RefCell<Vec<(u32, u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn done(error: u32, bytes: u32, ov: *mut Overlapped, _flags: u32) {
    ROUTINES.with_borrow_mut(|r| r.push((error, bytes, ov as usize)));
}

unsafe fn routines() -> bool {
    unsafe {
        let (client, peer) = pair();
        let mut ov = NOTHING;
        let mut bytes = [0u8; 8];
        let into = Buffer { length: 8, at: bytes.as_mut_ptr() };
        let (mut flags, mut n) = (0, 0);
        let mut ok =
            WSARecv(peer, &into, 1, &mut n, &mut flags, &mut ov, Some(done)) == -1 && WSAGetLastError() == PENDING;
        ok &= step(line!(), SleepEx(0, 1) == 0);
        send(client, b"now".as_ptr(), 3, 0);
        ok &= step(line!(), SleepEx(5000, 1) == 0xC0);
        let at = &raw mut ov as usize;
        ok &= step(line!(), ROUTINES.with_borrow(|r| r[..] == [(0, 3, at)]));
        // one that ends at once runs its routine at the next alertable wait, too
        send(client, b"more".as_ptr(), 4, 0);
        ok &= step(line!(), WSARecv(peer, &into, 1, &mut n, &mut flags, &mut ov, Some(done)) == 0 && n == 4);
        ok &= step(line!(), SleepEx(5000, 1) == 0xC0 && ROUTINES.with_borrow(|r| r.len() == 2));
        closesocket(client);
        closesocket(peer);
        ok
    }
}

pub(crate) struct Got {
    pub(crate) ok: bool,
    pub(crate) bytes: u32,
    pub(crate) key: usize,
    pub(crate) ov: usize,
}

pub(crate) unsafe fn packet(port: usize, ms: u32) -> Got {
    let (mut bytes, mut key, mut ov) = (0, 0, null_mut());
    let ok = unsafe { GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ov, ms) } != 0;
    Got { ok, bytes, key, ov: ov as usize }
}

unsafe fn ports() -> bool {
    unsafe {
        let port = CreateIoCompletionPort(usize::MAX, 0, 0, 0);
        let (client, peer) = pair();
        let mut ok = port != 0 && CreateIoCompletionPort(peer, port, 7, 0) == port;
        // a worker waits at the port while another thread sends
        let worker = std::thread::spawn(move || {
            let got = packet(port, 5000);
            (got.ok, got.bytes, got.key, got.ov)
        });
        let mut ov = NOTHING;
        let mut bytes = [0u8; 8];
        let into = Buffer { length: 8, at: bytes.as_mut_ptr() };
        let mut flags = 0;
        ok &= step(line!(), WSARecv(peer, &into, 1, null_mut(), &mut flags, &mut ov, None) == -1);
        std::thread::sleep(std::time::Duration::from_millis(200));
        send(client, b"port".as_ptr(), 4, 0);
        ok &= step(line!(), worker.join().is_ok_and(|g| g == (true, 4, 7, &raw mut ov as usize)));
        ok &= step(line!(), PostQueuedCompletionStatus(port, 5, 6, 0x1234) != 0);
        let mut entries = [Entry::default(); 4];
        let mut removed = 0;
        ok &= step(
            line!(),
            GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 4, &mut removed, 1000, 0) != 0
                && removed == 1
                && (entries[0].bytes, entries[0].key, entries[0].overlapped) == (5, 6, 0x1234),
        );
        // the end of the connection: a receive of nothing
        WSARecv(peer, &into, 1, null_mut(), &mut flags, &mut ov, None);
        closesocket(client);
        let got = packet(port, 5000);
        ok &= step(line!(), got.ok && got.bytes == 0 && got.ov == &raw mut ov as usize);
        closesocket(peer);
        CloseHandle(port);
        ok
    }
}

/// The function a GUID of `mswsock` names.
pub(crate) unsafe fn extension<T: Copy>(socket: usize, guid: (u32, u16, u16, [u8; 8])) -> Option<T> {
    let mut id = [0u8; 16];
    id[..4].copy_from_slice(&guid.0.to_le_bytes());
    id[4..6].copy_from_slice(&guid.1.to_le_bytes());
    id[6..8].copy_from_slice(&guid.2.to_le_bytes());
    id[8..].copy_from_slice(&guid.3);
    let (mut pointer, mut returned) = (0usize, 0);
    let failed = unsafe { WSAIoctl(socket, 0xC800_0006, id.as_ptr(), 16, &mut pointer, 8, &mut returned, 0, 0) } != 0;
    (!failed && pointer != 0).then(|| unsafe { std::mem::transmute_copy(&pointer) })
}

const TAIL: [u8; 8] = [0x95, 0xCA, 0, 0x80, 0x5F, 0x48, 0xA1, 0x92];
pub(crate) const ACCEPT_EX: (u32, u16, u16, [u8; 8]) = (0xB536_7DF1, 0xCBAC, 0x11CF, TAIL);
const ADDRESSES: (u32, u16, u16, [u8; 8]) = (0xB536_7DF2, 0xCBAC, 0x11CF, TAIL);
pub(crate) const CONNECT_EX: (u32, u16, u16, [u8; 8]) =
    (0x25A2_07B9, 0xDDF3, 0x4660, [0x8E, 0xE9, 0x76, 0xE5, 0x8C, 0x74, 0x06, 0x3E]);
const DISCONNECT_EX: (u32, u16, u16, [u8; 8]) =
    (0x7FDA_2E11, 0x8630, 0x436F, [0xA0, 0x31, 0xF5, 0x36, 0xA6, 0xEE, 0xC1, 0x57]);

/// AcceptEx and ConnectEx with a completion port, against `to` (None: over loopback).
unsafe fn extensions(web: u16) -> Option<bool> {
    unsafe {
        let (server, at) = listener();
        let accept_ex: AcceptEx = extension(server, ACCEPT_EX)?;
        let addresses: Addresses = extension(server, ADDRESSES)?;
        let connect_ex: ConnectEx = extension(server, CONNECT_EX)?;
        let disconnect_ex: DisconnectEx = extension(server, DISCONNECT_EX)?;
        let port = CreateIoCompletionPort(usize::MAX, 0, 0, 0);
        let (client, peer) = (socket(2, 1, 6), socket(2, 1, 6));
        CreateIoCompletionPort(server, port, 1, 0);
        CreateIoCompletionPort(client, port, 2, 0);
        let mut buffer = [0u8; 16 + 64];
        let (mut waiting, mut connecting, mut n) = (NOTHING, NOTHING, 0);
        let mut ok = accept_ex(server, peer, buffer.as_mut_ptr(), 16, 32, 32, &mut n, &mut waiting) == 0
            && WSAGetLastError() == PENDING;
        // ConnectEx wants a bound socket
        ok &= step(
            line!(),
            connect_ex(client, at.as_ptr(), 16, null(), 0, &mut n, &mut connecting) == 0 && WSAGetLastError() == 10022,
        );
        bind(client, address([0; 4], 0).as_ptr(), 16);
        let started = connect_ex(client, at.as_ptr(), 16, b"early".as_ptr(), 5, &mut n, &mut connecting);
        ok &= step(line!(), started != 0 || WSAGetLastError() == PENDING);
        let (first, second) = (packet(port, 5000), packet(port, 5000));
        for got in [first, second] {
            ok &= step(line!(), got.ok && got.bytes == 5 && (got.key == 1 || got.key == 2));
        }
        ok &= step(line!(), &buffer[..5] == b"early");
        let (mut local, mut remote, mut l, mut r) = (null(), null(), 0, 0);
        addresses(buffer.as_ptr(), 16, 32, 32, &mut local, &mut l, &mut remote, &mut r);
        let port_of = |a: *const u8| u16::from_be_bytes([*a.add(2), *a.add(3)]);
        ok &= step(line!(), l == 16 && r == 16 && port_of(local) == u16::from_be_bytes([at[2], at[3]]));
        let (mut name, mut length) = ([0u8; 16], 16);
        ok &= step(
            line!(),
            getpeername(peer, name.as_mut_ptr(), &mut length) == 0 && port_of(remote) == port_of(name.as_ptr()),
        );
        let mut ov = NOTHING;
        ok &= step(line!(), disconnect_ex(client, &mut ov, 2, 0) != 0);
        ok &= step(line!(), packet(port, 5000).ov == &raw mut ov as usize);
        // the socket is new again
        ok &= step(line!(), connect(client, at.as_ptr(), 16) == 0);
        for socket in [client, peer, server] {
            closesocket(socket);
        }
        // over the network
        let out = socket(2, 1, 6);
        CreateIoCompletionPort(out, port, 3, 0);
        bind(out, address([0; 4], 0).as_ptr(), 16);
        let request = b"GET /index.html HTTP/1.0\r\nHost: test\r\n\r\n";
        let to = address([10, 0, 2, 2], web);
        let started = connect_ex(out, to.as_ptr(), 16, request.as_ptr(), request.len() as u32, &mut n, &mut connecting);
        ok &= step(line!(), started != 0 || WSAGetLastError() == PENDING);
        let got = packet(port, 8000);
        ok &= step(line!(), got.ok && got.bytes as usize == request.len() && got.key == 3);
        ok &= step(line!(), recv(out, buffer.as_mut_ptr(), 16, 0) > 0);
        closesocket(out);
        // refused
        let away = socket(2, 1, 6);
        CreateIoCompletionPort(away, port, 4, 0);
        bind(away, address([0; 4], 0).as_ptr(), 16);
        connect_ex(away, address([10, 0, 2, 2], 1).as_ptr(), 16, null(), 0, &mut n, &mut connecting);
        let got = packet(port, 8000);
        let error = GetLastError();
        ok &= step(line!(), !got.ok && got.key == 4 && (error == 1225 || error == 121));
        closesocket(away);
        CloseHandle(port);
        Some(ok)
    }
}

/// Bad pointers and sizes get errors, a buffer that is gone when the data comes ends the operation with one, and the
/// number of waiting operations is bounded.
unsafe fn hostile() -> bool {
    unsafe {
        let (client, peer) = pair();
        let bad = 0x10 as *mut Overlapped;
        let kernel = 0xFFFF_8000_0000_0000usize as *mut u8;
        let mut bytes = [0u8; 8];
        let into = Buffer { length: 8, at: bytes.as_mut_ptr() };
        let outside = Buffer { length: 8, at: kernel };
        let huge = Buffer { length: u32::MAX, at: bytes.as_mut_ptr() };
        let (mut flags, mut n, mut ov) = (0, 0, NOTHING);
        let mut ok = WSARecv(peer, &into, 1, null_mut(), &mut flags, bad, None) == -1
            && WSARecv(peer, &outside, 1, &mut n, &mut flags, &mut ov, None) == -1
            && WSARecv(peer, &huge, 1, &mut n, &mut flags, &mut ov, None) == -1
            && WSARecv(peer, &into, u32::MAX, &mut n, &mut flags, &mut ov, None) == -1
            && WSASend(client, &huge, 1, &mut n, 0, &mut ov, None) == -1
            && WSASend(client, &outside, 1, &mut n, 0, &mut ov, None) == -1
            && WSAGetOverlappedResult(peer, bad, &mut n, 1, &mut flags) == 0
            && GetQueuedCompletionStatus(0x1234, &mut n, &mut 0, &mut null_mut(), 0) == 0
            && CreateIoCompletionPort(peer, 0x1234, 0, 0) == 0;
        let (server, _) = listener();
        if let Some(accept_ex) = extension::<AcceptEx>(server, ACCEPT_EX) {
            let fresh = socket(2, 1, 6);
            ok &= step(
                line!(),
                accept_ex(server, fresh, bytes.as_mut_ptr(), u32::MAX, 32, 32, &mut n, &mut ov) == 0
                    && accept_ex(server, fresh, kernel, 0, 32, 32, &mut n, &mut ov) == 0
                    && accept_ex(server, client, bytes.as_mut_ptr(), 0, 32, 32, &mut n, &mut ov) == 0,
            );
            closesocket(fresh);
        }
        closesocket(server);
        // the page is given back while a receive waits for it
        let page = VirtualAlloc(null_mut(), 4096, 0x3000, 4);
        let gone = Buffer { length: 16, at: page };
        let event = WSACreateEvent();
        let mut late = Overlapped { event, ..NOTHING };
        ok &= step(line!(), WSARecv(peer, &gone, 1, null_mut(), &mut flags, &mut late, None) == -1);
        VirtualFree(page, 0, 0x8000);
        send(client, b"x".as_ptr(), 1, 0);
        ok &=
            step(line!(), WaitForSingleObject(event, 5000) == 0 && result(peer, &mut late, false) == (false, 0, 10014));
        // what the failed receive left
        ok &= step(line!(), recv(peer, bytes.as_mut_ptr(), 8, 0) == 1);
        // at most so many wait at once
        let mut many = vec![Overlapped { event, ..NOTHING }; 80];
        let mut refused = 0;
        for ov in &mut many {
            flags = 0;
            WSARecv(peer, &into, 1, null_mut(), &mut flags, ov, None);
            refused += u32::from(WSAGetLastError() == 10055);
        }
        ok &= step(line!(), refused == 16);
        closesocket(peer);
        closesocket(client);
        WSACloseEvent(event);
        ok
    }
}

pub unsafe fn run(web: u16) {
    unsafe {
        said("overlapped", with_events());
        said("routines", routines());
        said("ports", ports());
        said("extensions", extensions(web) == Some(true));
        said("hostile-io", hostile());
        crate::netreview::run(web);
    }
}
