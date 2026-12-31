//! Cases of overlapped socket I/O that a review of #312 found wrong: what a socket reserved for AcceptEx may do, a
//! client that says nothing, moved handles, routines on sockets that are not overlapped, failed calls, cut datagrams
//! and large sends to the network.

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

/// A send to the network that is more than the peer's window returns at once and ends later.
unsafe fn large(web: u16) -> bool {
    unsafe {
        let out = socket(2, 1, 6);
        let mut ok = step(line!(), connect(out, address([10, 0, 2, 2], web).as_ptr(), 16) == 0);
        let event = WSACreateEvent();
        let mut data = vec![b'x'; 200 * 1024];
        let all = Buffer { length: data.len() as u32, at: data.as_mut_ptr() };
        let mut ov = Overlapped { event, ..NOTHING };
        let mut n = 0;
        ok &= step(line!(), WSASend(out, &all, 1, &mut n, 0, &mut ov, None) == -1 && WSAGetLastError() == PENDING);
        // the server takes it or gives the connection up; either way the operation ends
        ok &= step(line!(), WaitForSingleObject(event, 60_000) == 0 && ov.internal as u32 != 0x103);
        let mut again = Overlapped { event, ..NOTHING };
        if WSASend(out, &all, 1, &mut n, 0, &mut again, None) == -1 && WSAGetLastError() == PENDING {
            closesocket(out);
            ok &= step(line!(), WaitForSingleObject(event, 5000) == 0 && again.internal as u32 != 0x103);
        } else {
            closesocket(out);
        }
        WSACloseEvent(event);
        ok
    }
}

pub unsafe fn run(web: u16) {
    unsafe {
        said("reserved", accepts() == Some(true));
        said("moved", moved_and_plain());
        said("cut", cut());
        said("large", large(web));
    }
}
