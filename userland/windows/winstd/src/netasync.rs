//! The asynchronous sockets of `net.rs` (#312): non-blocking `connect`, `WSAAsyncSelect` and events in the wait
//! functions. Overlapped I/O is in `netoverlapped.rs`.

use crate::netapi::*;
use std::ptr::{null, null_mut};

unsafe fn connecting(web: u16) -> bool {
    unsafe {
        let (server, at) = listener();
        let (client, would, writable, except, error) = begin(&at);
        let here = would && writable && !except && error == 0;
        let again = connect(client, at.as_ptr(), 16) == -1 && WSAGetLastError() == 10056;
        let (refused, would, writable, except, error) = begin(&address([127, 0, 0, 1], 9));
        let nobody = would && !writable && except && error == 10061;
        // the network: the answer to the SYN comes later
        let (out, would, writable, except, error) = begin(&address([10, 0, 2, 2], web));
        let mut answer = [0u8; 4096];
        let request = b"GET /index.html HTTP/1.0\r\nHost: test\r\n\r\n";
        let sent = send(out, request.as_ptr(), request.len() as i32, 0) == request.len() as i32;
        let mut readable = set_of(out);
        let came = select(0, &mut readable, null_mut(), null_mut(), &[6, 0]) == 1;
        let outside =
            would && writable && !except && error == 0 && sent && came && recv(out, answer.as_mut_ptr(), 4096, 0) > 0;
        let (away, would, writable, except, error) = begin(&address([10, 0, 2, 2], 1));
        // (the emulated network may not pass the refusal on: then the connection times out)
        let closed = would && !writable && except && (error == 10061 || error == 10060);
        for socket in [client, server, refused, out, away] {
            closesocket(socket);
        }
        step(1, here) && step(2, again) && step(3, nobody) && step(4, outside) && step(5, closed)
    }
}

/// A window that takes the notices.
unsafe fn window() -> usize {
    let name: Vec<u16> = "netnotices\0".encode_utf16().collect();
    let class = Class {
        style: 0,
        procedure: DefWindowProcW,
        extra: [0; 2],
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 0,
        menu: null(),
        name: name.as_ptr(),
    };
    unsafe {
        RegisterClassW(&class);
        CreateWindowExW(0, name.as_ptr(), null(), 0, 0, 0, 100, 100, 0, 0, 0, 0)
    }
}

/// The next message of this kind, within two seconds.
unsafe fn next(window: usize, kind: u32) -> Option<(usize, i32, i32)> {
    let mut message = Message::default();
    for _ in 0..200 {
        if unsafe { PeekMessageW(&mut message, window, kind, kind, 1) } != 0 && message.message == kind {
            let lparam = message.lparam as u32;
            return Some((message.wparam, i32::from(lparam as u16), (lparam >> 16) as i32));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    None
}

unsafe fn messages() -> bool {
    unsafe {
        let hwnd = window();
        let (server, at) = listener();
        let mut ok = WSAAsyncSelect(server, hwnd, NOTICE, FD_ACCEPT) == 0;
        let client = socket(2, 1, 6);
        ok &= step(line!(), WSAAsyncSelect(client, hwnd, NOTICE, FD_CONNECT | FD_WRITE | FD_READ | FD_CLOSE) == 0);
        ok &= step(line!(), connect(client, at.as_ptr(), 16) == -1 && WSAGetLastError() == WOULD_BLOCK);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.extend(next(hwnd, NOTICE));
        }
        ok &= step(
            line!(),
            seen.contains(&(server, FD_ACCEPT, 0))
                && seen.contains(&(client, FD_CONNECT, 0))
                && seen.contains(&(client, FD_WRITE, 0)),
        );
        let peer = accept(server, null_mut(), null_mut());
        send(peer, b"abc".as_ptr(), 3, 0);
        ok &= step(line!(), next(hwnd, NOTICE) == Some((client, FD_READ, 0)));
        // rearmed by recv: what is left is told again
        let mut byte = 0u8;
        recv(client, &mut byte, 1, 0);
        ok &= step(line!(), next(hwnd, NOTICE) == Some((client, FD_READ, 0)));
        closesocket(peer);
        ok &= step(line!(), next(hwnd, NOTICE) == Some((client, FD_CLOSE, 0)));
        // a refused connection tells its error
        let refused = socket(2, 1, 6);
        WSAAsyncSelect(refused, hwnd, NOTICE, FD_CONNECT);
        connect(refused, address([127, 0, 0, 1], 9).as_ptr(), 16);
        ok &= step(line!(), next(hwnd, NOTICE) == Some((refused, FD_CONNECT, 10061)));
        ok &= step(line!(), WSAAsyncSelect(client, hwnd + 0x999, NOTICE, FD_READ) == -1);
        ok &= step(line!(), WSAAsyncSelect(client, hwnd, NOTICE, 0) == 0);
        let mut host = [0u8; 1024];
        let handle = WSAAsyncGetHostByName(hwnd, HOST, c"localhost".as_ptr(), host.as_mut_ptr(), 1024);
        ok &= step(line!(), handle != 0 && next(hwnd, HOST).is_some_and(|m| m.0 == handle && m.1 > 0 && m.2 == 0));
        ok &= step(
            line!(),
            WSAAsyncGetHostByName(hwnd, HOST, c"localhost".as_ptr(), host.as_mut_ptr(), 8) != 0
                && next(hwnd, HOST).is_some_and(|m| m.2 == 10055),
        );
        for socket in [client, server, refused] {
            closesocket(socket);
        }
        DestroyWindow(hwnd);
        ok
    }
}

/// A selected event is set while the program waits with the plain wait function.
unsafe fn plain_waits() -> bool {
    unsafe {
        let (client, peer) = pair();
        let event = WSACreateEvent();
        let mut ok = WSAEventSelect(peer, event, FD_READ) == 0 && WaitForSingleObject(event, 0) == 0x102;
        let sender = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            send(client, b"x".as_ptr(), 1, 0)
        });
        ok &= step(line!(), WaitForSingleObject(event, 5000) == 0);
        let mut out = [0u32; 11];
        ok &= step(line!(), WSAEnumNetworkEvents(peer, event, &mut out) == 0 && out[0] == FD_READ as u32);
        ok &= step(line!(), sender.join().is_ok_and(|n| n == 1));
        WSAResetEvent(event);
        WSACloseEvent(event);
        closesocket(client);
        closesocket(peer);
        ok
    }
}

/// The notices by window messages; they need the desktop.
pub fn notices() {
    let mut data = [0u64; 64];
    unsafe {
        WSAStartup(0x202, data.as_mut_ptr().cast());
        said("messages", messages());
    }
}

pub fn run(web: &str) {
    let web = web.parse().unwrap_or(0);
    unsafe {
        said("connecting", connecting(web));
        said("waits", plain_waits());
        crate::netoverlapped::run(web);
    }
}
