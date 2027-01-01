//! Cases of overlapped socket I/O that a review of #312 found wrong: what a socket reserved for AcceptEx may do, a
//! client that says nothing, moved handles, routines on sockets that are not overlapped, failed calls, cut datagrams
//! and the send buffer of network connections.

use crate::netapi::*;
use crate::netoverlapped::{ACCEPT_EX, extension, packet, result};
use std::ptr::null_mut;

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSASocketW(family: i32, kind: i32, protocol: i32, info: usize, group: u32, flags: u32) -> usize;
    fn shutdown(socket: usize, how: i32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DuplicateHandle(
        source_process: usize,
        source: usize,
        target_process: usize,
        target: *mut usize,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
}

thread_local! {
    static FLAGS: std::cell::RefCell<Vec<(u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn noted(error: u32, _bytes: u32, _ov: *mut Overlapped, flags: u32) {
    FLAGS.with_borrow_mut(|f| f.push((error, flags)));
}

/// A silent client does not keep the next AcceptEx waiting; a socket given to AcceptEx is taken until it ends.
unsafe fn accepts() -> Option<bool> {
    unsafe {
        let (server, at) = listener();
        let accept_ex: AcceptEx = extension(server, ACCEPT_EX)?;
        let port = CreateIoCompletionPort(usize::MAX, 0, 0, 0);
        CreateIoCompletionPort(server, port, 1, 0);
        let (first, second, spare) = (socket(2, 1, 6), socket(2, 1, 6), socket(2, 1, 6));
        let mut buffers = [[0u8; 16 + 64]; 3];
        let (mut one, mut two, mut three, mut n) = (NOTHING, NOTHING, NOTHING, 0);
        let mut ok = true;
        for (into, buffer, ov) in [(first, 0, &mut one), (second, 1, &mut two)] {
            ok &= step(
                line!(),
                accept_ex(server, into, buffers[buffer].as_mut_ptr(), 16, 32, 32, &mut n, ov) == 0
                    && WSAGetLastError() == PENDING,
            );
        }
        ok &= step(line!(), accept_ex(server, first, buffers[2].as_mut_ptr(), 16, 32, 32, &mut n, &mut three) == 0);
        ok &= step(line!(), WSAGetLastError() == 10022);
        ok &= step(line!(), connect(first, at.as_ptr(), 16) == -1 && WSAGetLastError() == 10022);
        ok &= step(line!(), bind(first, at.as_ptr(), 16) == -1 && WSAGetLastError() == 10022);
        let (silent, talking) = (socket(2, 1, 6), socket(2, 1, 6));
        connect(silent, at.as_ptr(), 16);
        ok &= step(line!(), !packet(port, 100).ok);
        connect(talking, at.as_ptr(), 16);
        send(talking, b"hi".as_ptr(), 2, 0);
        let got = packet(port, 5000);
        ok &= step(line!(), got.ok && got.bytes == 2 && got.ov == &raw mut two as usize);
        // closing the socket for the connection ends the AcceptEx that waits for its data
        closesocket(first);
        let got = packet(port, 5000);
        ok &= step(line!(), !got.ok && got.ov == &raw mut one as usize && GetLastError() == 995);
        // and also one that still waits for a connection
        ok &= step(
            line!(),
            accept_ex(server, spare, buffers[2].as_mut_ptr(), 16, 32, 32, &mut n, &mut three) == 0
                && WSAGetLastError() == PENDING,
        );
        closesocket(spare);
        let got = packet(port, 5000);
        ok &= step(line!(), !got.ok && got.ov == &raw mut three as usize);
        for socket in [second, silent, talking, server] {
            closesocket(socket);
        }
        CloseHandle(port);
        Some(ok)
    }
}

unsafe fn moved_and_plain() -> bool {
    unsafe {
        // a pending receive goes with the handle
        let (client, peer) = pair();
        let event = WSACreateEvent();
        let mut ov = Overlapped { event, ..NOTHING };
        let mut bytes = [0u8; 8];
        let into = Buffer { length: 8, at: bytes.as_mut_ptr() };
        let (mut flags, mut n) = (0, 0);
        let mut ok = step(line!(), WSARecv(peer, &into, 1, null_mut(), &mut flags, &mut ov, None) == -1);
        let mut moved = 0;
        ok &= step(line!(), DuplicateHandle(usize::MAX, peer, usize::MAX, &mut moved, 0, 0, 3) != 0);
        send(client, b"on".as_ptr(), 2, 0);
        ok &= step(line!(), WaitForSingleObject(event, 5000) == 0 && result(moved, &mut ov, false) == (true, 2, 0));
        // a call that fails does not leave the OVERLAPPED pending
        shutdown(client, 1);
        let out = Buffer { length: 2, at: bytes.as_mut_ptr() };
        let mut late = Overlapped { event, ..NOTHING };
        ok &= step(line!(), WSASend(client, &out, 1, &mut n, 0, &mut late, None) == -1);
        ok &= step(line!(), WSAGetLastError() != PENDING && late.internal != 0x103);
        closesocket(client);
        closesocket(moved);
        // a routine on a socket that was not made for overlapped use
        let (server, at) = listener();
        let plain = WSASocketW(2, 1, 6, 0, 0, 0);
        ok &= step(line!(), connect(plain, at.as_ptr(), 16) == 0);
        let other = accept(server, null_mut(), null_mut());
        let mut own = NOTHING;
        let out = Buffer { length: 2, at: bytes.as_mut_ptr() };
        ok &= step(line!(), WSASend(plain, &out, 1, &mut n, 0, &mut own, Some(noted)) == 0);
        ok &= step(line!(), SleepEx(5000, 1) == 0xC0 && FLAGS.with_borrow(|f| f[..] == [(0, 0)]));
        for socket in [plain, other, server] {
            closesocket(socket);
        }
        WSACloseEvent(event);
        ok
    }
}

/// The routine of a datagram that did not fit is told so in the flags.
unsafe fn cut() -> bool {
    unsafe {
        FLAGS.with_borrow_mut(Vec::clear);
        let (udp, other) = (socket(2, 2, 17), socket(2, 2, 17));
        let (mut here, mut length) = (address([127, 0, 0, 1], 0), 16);
        bind(udp, here.as_ptr(), 16);
        getsockname(udp, here.as_mut_ptr(), &mut length);
        let mut bytes = [0u8; 4];
        let into = Buffer { length: 4, at: bytes.as_mut_ptr() };
        let (mut flags, mut ov) = (0, NOTHING);
        let mut ok = step(line!(), WSARecv(udp, &into, 1, null_mut(), &mut flags, &mut ov, Some(noted)) == -1);
        sendto(other, b"datagram".as_ptr(), 8, 0, here.as_ptr(), 16);
        ok &= step(line!(), SleepEx(5000, 1) == 0xC0 && FLAGS.with_borrow(|f| f[..] == [(10040, 0x8000)]));
        closesocket(udp);
        closesocket(other);
        ok
    }
}

/// The send buffer of a network connection, against a server that reads nothing for eight seconds: a send that does
/// not wait never waits, a blocking one outlasts the silence, a cancelled one leaves no gap, and `closesocket` right
/// after loses nothing. The server checks the bytes: `a`s, then one `Z`.
unsafe fn buffered(sink: u16) -> bool {
    unsafe {
        let out = socket(2, 1, 6);
        let mut ok = step(line!(), connect(out, address([10, 0, 2, 2], sink).as_ptr(), 16) == 0);
        let mut data = vec![b'a'; 1 << 20];
        nonblocking(out);
        let start = std::time::Instant::now();
        let mut full = false;
        for _ in 0..4096 {
            if send(out, data.as_ptr(), 1 << 16, 0) == -1 {
                full = WSAGetLastError() == WOULD_BLOCK;
                break;
            }
        }
        ok &= step(line!(), full && start.elapsed().as_secs() < 4);
        let mut off = 0;
        ioctlsocket(out, FIONBIO, &mut off);
        for _ in 0..3 {
            ok &= step(line!(), send(out, data.as_ptr(), 1 << 20, 0) == 1 << 20);
        }
        let event = WSACreateEvent();
        let all = Buffer { length: data.len() as u32, at: data.as_mut_ptr() };
        let mut ov = Overlapped { event, ..NOTHING };
        let mut n = 0;
        if WSASend(out, &all, 1, &mut n, 0, &mut ov, None) == -1 {
            ok &= step(line!(), WSAGetLastError() == PENDING);
            CancelIoEx(out, &mut ov);
        }
        ok &= step(line!(), WaitForSingleObject(event, 5000) == 0);
        ok &= step(line!(), send(out, b"Z".as_ptr(), 1, 0) == 1);
        closesocket(out);
        WSACloseEvent(event);
        ok
    }
}

pub unsafe fn run() {
    unsafe {
        said("reserved", accepts() == Some(true));
        said("moved", moved_and_plain());
        said("cut", cut());
        let sink = std::env::args().nth(4).and_then(|a| a.parse().ok()).unwrap_or(0);
        said("buffered", buffered(sink));
    }
}
