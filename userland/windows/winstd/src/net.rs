//! `hello-winstd net <web port> <udp echo port>`: Windows' sockets (#312) through Rust's standard library, and what it
//! does not use (select, WSAPoll, event objects, the old name lookup, hostile pointers) through `ws2_32`.
//! `hello-winstd netserve <port>` answers one connection from the network.

use std::ffi::c_char;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

#[repr(C)]
struct FdSet {
    count: u32,
    sockets: [usize; 64],
}

#[repr(C)]
struct PollFd {
    socket: usize,
    events: i16,
    returned: i16,
}

#[repr(C)]
struct HostEntry {
    name: *const c_char,
    aliases: *const usize,
    family: i16,
    length: i16,
    addresses: *const *const [u8; 4],
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut [u8; 408]) -> i32;
    fn WSAGetLastError() -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn closesocket(socket: usize) -> i32;
    fn bind(socket: usize, address: *const u8, length: i32) -> i32;
    fn listen(socket: usize, backlog: i32) -> i32;
    fn accept(socket: usize, address: *mut u8, length: *mut i32) -> usize;
    fn connect(socket: usize, address: *const u8, length: i32) -> i32;
    fn getsockname(socket: usize, address: *mut u8, length: *mut i32) -> i32;
    fn send(socket: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
    fn recv(socket: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    fn ioctlsocket(socket: usize, command: u32, argument: *mut u32) -> i32;
    fn select(n: i32, read: *mut FdSet, write: *mut FdSet, except: *mut FdSet, timeout: *const [i32; 2]) -> i32;
    fn WSAPoll(entries: *mut PollFd, count: u32, timeout: i32) -> i32;
    fn WSACreateEvent() -> usize;
    fn WSACloseEvent(event: usize) -> i32;
    fn WSAEventSelect(socket: usize, event: usize, events: i32) -> i32;
    fn WSAEnumNetworkEvents(socket: usize, event: usize, out: *mut [u32; 11]) -> i32;
    fn WSAWaitForMultipleEvents(count: u32, events: *const usize, all: i32, ms: u32, alertable: i32) -> u32;
    fn gethostbyname(name: *const c_char) -> *const HostEntry;
    fn WSACleanup() -> i32;
    fn WSASocketW(family: i32, kind: i32, protocol: i32, info: *const u8, group: u32, flags: u32) -> usize;
    fn WSADuplicateSocketA(socket: usize, process: u32, info: *mut u8) -> i32;
    fn WSARecvFrom(
        socket: usize,
        buffers: *const Buffer,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        from: *mut u8,
        length: *mut i32,
        overlapped: usize,
        routine: usize,
    ) -> i32;
    fn inet_ntoa(address: u32) -> *const c_char;
    fn getaddrinfo(node: *const c_char, service: *const c_char, hints: *const u8, result: *mut usize) -> i32;
}

#[repr(C)]
struct Buffer {
    length: u32,
    at: *mut u8,
}

const FIONBIO: u32 = 0x8004_667E;
const FIONREAD: u32 = 0x4004_667F;
const FD_READ: i32 = 1;
const FD_ACCEPT: i32 = 8;
const FD_CONNECT: i32 = 0x10;
const FD_CLOSE: i32 = 0x20;

fn said(what: &str, ok: bool) {
    println!("net {what} {}", if ok { "ok" } else { "failed" });
}

/// The web server of the host, and the UDP echo there.
fn outside(web: u16, echo: u16) -> std::io::Result<()> {
    let mut stream = TcpStream::connect(("10.0.2.2", web))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(b"GET /index.html HTTP/1.0\r\nHost: test\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    said("tcp", answer.contains("DerpOS TCP test OK") && stream.peer_addr()?.port() == web);
    let udp = UdpSocket::bind("0.0.0.0:0")?;
    udp.set_read_timeout(Some(Duration::from_secs(5)))?;
    udp.send_to(b"over udp", ("10.0.2.2", echo))?;
    let mut buffer = [0u8; 64];
    let (n, from) = udp.recv_from(&mut buffer)?;
    said("udp", &buffer[..n] == b"over udp" && from.port() == echo);
    Ok(())
}

/// A server and a client of this program, the server in a thread.
fn loopback(here: &str) -> std::io::Result<bool> {
    let listener = TcpListener::bind((here, 0))?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut peer, _) = listener.accept()?;
        let mut all = Vec::new();
        peer.read_to_end(&mut all)?;
        all.reverse();
        peer.write_all(&all)
    });
    let mut client = TcpStream::connect(address)?;
    let mut copy = client.try_clone()?;
    client.set_nodelay(true)?;
    client.write_all(b"olleh")?;
    client.shutdown(Shutdown::Write)?;
    let mut back = String::new();
    copy.read_to_string(&mut back)?;
    let joined = server.join().is_ok_and(|r| r.is_ok());
    Ok(joined && back == "hello" && client.peer_addr()? == address)
}

fn modes() -> std::io::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let empty = listener.accept().is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
    let udp = UdpSocket::bind("127.0.0.1:0")?;
    udp.set_read_timeout(Some(Duration::from_millis(100)))?;
    let late = udp.recv(&mut [0; 8]).is_err_and(|e| e.kind() == ErrorKind::TimedOut);
    let refused = TcpStream::connect("127.0.0.1:9").is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused);
    udp.connect(udp.local_addr()?)?;
    udp.send(b"datagram")?;
    let mut short = [0u8; 4];
    let cut = udp.recv(&mut short).is_err_and(|e| e.raw_os_error() == Some(10040)) && &short == b"data";
    Ok(empty && late && refused && cut)
}

fn names() -> bool {
    let local = ("localhost", 80).to_socket_addrs().is_ok_and(|mut a| a.any(|a| a.ip().is_loopback()));
    let own = ("derpos", 1).to_socket_addrs().is_ok_and(|mut a| a.next().is_some());
    let none = ("no such name", 1).to_socket_addrs().is_err();
    let old = unsafe {
        let entry = gethostbyname(c"localhost".as_ptr());
        !entry.is_null() && (*entry).family == 2 && (*entry).length == 4 && **(*entry).addresses == [127, 0, 0, 1]
    };
    local && own && none && old
}

/// A listener on 127.0.0.1 made with `ws2_32`, and its address.
unsafe fn raw_listener() -> (usize, [u8; 16]) {
    unsafe {
        let server = socket(2, 1, 6);
        let mut address = [0u8; 16];
        (address[0], address[4], address[7]) = (2, 127, 1);
        let mut length = 16;
        bind(server, address.as_ptr(), 16);
        listen(server, 4);
        getsockname(server, address.as_mut_ptr(), &mut length);
        (server, address)
    }
}

fn set_of(socket: usize) -> FdSet {
    let mut set = FdSet { count: 1, sockets: [0; 64] };
    set.sockets[0] = socket;
    set
}

unsafe fn selecting() -> bool {
    unsafe {
        let (server, address) = raw_listener();
        let (now, soon) = ([0, 0], [2, 0]);
        let null = std::ptr::null_mut();
        let mut set = set_of(server);
        let nothing = select(0, &mut set, null, null, &now) == 0 && set.count == 0;
        let client = socket(2, 1, 6);
        connect(client, address.as_ptr(), 16);
        set = set_of(server);
        let waiting = select(0, &mut set, null, null, &soon) == 1 && set.sockets[0] == server;
        let peer = accept(server, std::ptr::null_mut(), std::ptr::null_mut());
        let mut write = set_of(client);
        let writable = select(0, null, &mut write, null, &soon) == 1;
        let mut polled = [PollFd { socket: peer, events: 0x300, returned: 0 }];
        let quiet = WSAPoll(polled.as_mut_ptr(), 1, 0) == 0;
        send(client, b"abc".as_ptr(), 3, 0);
        let came = WSAPoll(polled.as_mut_ptr(), 1, 2000) == 1 && polled[0].returned & 0x100 != 0;
        let mut count = 0;
        let counted = ioctlsocket(peer, FIONREAD, &mut count) == 0 && count == 3;
        let mut on = 1;
        ioctlsocket(peer, FIONBIO, &mut on);
        let mut buffer = [0u8; 8];
        let read = recv(peer, buffer.as_mut_ptr(), 8, 0) == 3;
        let blocked = recv(peer, buffer.as_mut_ptr(), 8, 0) == -1 && WSAGetLastError() == 10035;
        for socket in [client, peer, server] {
            closesocket(socket);
        }
        nothing && waiting && writable && quiet && came && counted && read && blocked
    }
}

/// Waits for the event and takes what happened.
unsafe fn happened(socket: usize, event: usize) -> u32 {
    unsafe {
        let mut out = [0u32; 11];
        if WSAWaitForMultipleEvents(1, &event, 0, 2000, 0) != 0 {
            return 0;
        }
        WSAEnumNetworkEvents(socket, event, &mut out);
        out[0]
    }
}

unsafe fn events() -> bool {
    unsafe {
        let (server, address) = raw_listener();
        let (accepts, client_event) = (WSACreateEvent(), WSACreateEvent());
        WSAEventSelect(server, accepts, FD_ACCEPT);
        let quiet = WSAWaitForMultipleEvents(1, &accepts, 0, 0, 0) == 0x102;
        let client = socket(2, 1, 6);
        WSAEventSelect(client, client_event, FD_CONNECT | FD_READ | FD_CLOSE);
        connect(client, address.as_ptr(), 16);
        let accepted = happened(server, accepts) == FD_ACCEPT as u32;
        let peer = accept(server, std::ptr::null_mut(), std::ptr::null_mut());
        let connected = happened(client, client_event) == FD_CONNECT as u32;
        send(peer, b"x".as_ptr(), 1, 0);
        let readable = happened(client, client_event) == FD_READ as u32;
        let mut byte = 0u8;
        recv(client, &mut byte, 1, 0);
        closesocket(peer);
        let closed = happened(client, client_event) & FD_CLOSE as u32 != 0;
        for socket in [client, server] {
            closesocket(socket);
        }
        let freed = WSACloseEvent(accepts) != 0 && WSACloseEvent(client_event) != 0;
        quiet && accepted && connected && readable && closed && freed
    }
}

/// Pointers, lengths and handles that are not the program's get an error, and the program goes on.
unsafe fn hostile() -> bool {
    unsafe {
        let bad = 0x10 as *mut u8;
        let kernel = 0xFFFF_8000_0000_0000usize as *mut u8;
        let s = socket(2, 1, 6);
        let mut result = 0;
        let mut length = 16;
        let mut set = set_of(s);
        set.count = u32::MAX;
        let null = std::ptr::null_mut();
        let pointers = bind(s, bad, 16) == -1
            && bind(s, kernel, 16) == -1
            && connect(s, bad, 16) == -1
            && getsockname(s, bad, &mut length) == -1
            && getsockname(s, kernel, kernel.cast()) == -1
            && getaddrinfo(bad.cast(), std::ptr::null(), std::ptr::null(), &mut result) != 0
            && WSAPoll(bad.cast(), 1, 0) == -1
            && select(0, bad.cast(), null, null, std::ptr::null()) == -1
            && select(0, &mut set, null, null, std::ptr::null()) == -1;
        let lengths = bind(s, b"\x02\0".as_ptr(), -1) == -1
            && bind(s, b"\x02\0".as_ptr(), 1 << 30) == -1
            && send(s, bad, -5, 0) == -1
            && WSAPoll(bad.cast(), u32::MAX, 0) == -1;
        let (udp, mut here) = (socket(2, 2, 17), [0u8; 16]);
        (here[0], here[4], here[7]) = (2, 127, 1);
        bind(udp, here.as_ptr(), 16);
        let buffers = send(udp, bad, 16, 0) == -1 && recv(udp, kernel, 16, 0) == -1;
        let handles = send(0x105, b"x".as_ptr(), 1, 0) == -1
            && WSAGetLastError() == 10038
            && send(1, b"x".as_ptr(), 1, 0) == -1
            && closesocket(usize::MAX) == -1
            && WSAEventSelect(s, 0x1234, 1) == -1;
        // as many sockets as a program may have, then no more
        let many: Vec<usize> = (0..64).map(|_| socket(2, 2, 17)).take_while(|&s| s != usize::MAX).collect();
        let limited = many.len() < 16 && WSAGetLastError() == 10024;
        for socket in many.into_iter().chain([s, udp]) {
            closesocket(socket);
        }
        // addresses at the end of the address space must not wrap around
        let end = (usize::MAX - 2) as *const u8;
        let wraps = WSASocketW(2, 1, 6, end, 0, 0) == usize::MAX
            && getaddrinfo(c"localhost".as_ptr(), std::ptr::null(), end, &mut result) == 10014;
        pointers && lengths && buffers && handles && limited && wraps
    }
}

/// `WSARecvFrom` with an address, the ANSI form of `WSADuplicateSocket`, and `inet_ntoa`'s own buffer.
unsafe fn details() -> bool {
    unsafe {
        let (udp, mut here) = (socket(2, 2, 17), [0u8; 16]);
        (here[0], here[4], here[7]) = (2, 127, 1);
        let mut length = 16;
        bind(udp, here.as_ptr(), 16);
        getsockname(udp, here.as_mut_ptr(), &mut length);
        connect(udp, here.as_ptr(), 16);
        send(udp, b"four".as_ptr(), 4, 0);
        let mut bytes = [0u8; 8];
        let buffer = Buffer { length: 8, at: bytes.as_mut_ptr() };
        let (mut got, mut flags, mut from) = (0, 0, [0u8; 16]);
        let came = WSARecvFrom(udp, &buffer, 1, &mut got, &mut flags, from.as_mut_ptr(), &mut length, 0, 0) == 0
            && got == 4
            && from == here;
        let mut info = [0xAAu8; 640];
        let shorter = WSADuplicateSocketA(udp, std::process::id(), info.as_mut_ptr()) == 0
            && info[372..].iter().all(|&b| b == 0xAA);
        closesocket(udp);
        let text = inet_ntoa(0x0403_0201);
        gethostbyname(c"localhost".as_ptr());
        let kept = std::ffi::CStr::from_ptr(text) == c"1.2.3.4";
        came && shorter && kept
    }
}

/// `closesocket` in one thread ends the accept, recv and select another one waits in.
unsafe fn wakes() -> bool {
    unsafe {
        let (server, address) = raw_listener();
        let client = socket(2, 1, 6);
        connect(client, address.as_ptr(), 16);
        let peer = accept(server, std::ptr::null_mut(), std::ptr::null_mut());
        let (idle, _) = raw_listener();
        let accepting = std::thread::spawn(move || accept(server, std::ptr::null_mut(), std::ptr::null_mut()));
        let receiving = std::thread::spawn(move || recv(peer, [0u8; 8].as_mut_ptr(), 8, 0));
        let selecting = std::thread::spawn(move || {
            let mut set = set_of(idle);
            let null = std::ptr::null_mut();
            select(0, &mut set, null, null, std::ptr::null())
        });
        std::thread::sleep(Duration::from_millis(300));
        for socket in [server, peer, idle] {
            closesocket(socket);
        }
        let ended = accepting.join().is_ok_and(|s| s == usize::MAX)
            && receiving.join().is_ok_and(|n| n == -1)
            && selecting.join().is_ok_and(|n| n == -1);
        closesocket(client);
        ended && send_ends()
    }
}

/// A blocking `send` that waits for room fails when the socket is closed, and nothing reaches the next socket.
unsafe fn send_ends() -> bool {
    unsafe {
        let (server, address) = raw_listener();
        let client = socket(2, 1, 6);
        connect(client, address.as_ptr(), 16);
        let peer = accept(server, std::ptr::null_mut(), std::ptr::null_mut());
        let sending = std::thread::spawn(move || {
            let data = vec![7u8; 1 << 22];
            send(client, data.as_ptr(), data.len() as i32, 0)
        });
        std::thread::sleep(Duration::from_millis(300));
        closesocket(client);
        let failed = sending.join().is_ok_and(|n| n == -1);
        closesocket(peer);
        closesocket(server);
        failed
    }
}

/// One blocking `send` of a mebibyte sends all of it.
fn bulk() -> std::io::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut client = TcpStream::connect(listener.local_addr()?)?;
    let (mut peer, _) = listener.accept()?;
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        peer.read_to_end(&mut all).map(|_| all)
    });
    let data: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 251) as u8).collect();
    let sent = client.write(&data)?;
    client.shutdown(Shutdown::Write)?;
    Ok(sent == data.len() && reader.join().is_ok_and(|r| r.is_ok_and(|all| all == data)))
}

/// The last `WSACleanup` closes the sockets.
unsafe fn cleanup() -> bool {
    unsafe {
        let s = socket(2, 2, 17);
        while WSACleanup() == 0 {}
        WSAStartup(0x0202, &mut [0; 408]);
        send(s, b"x".as_ptr(), 1, 0) == -1 && WSAGetLastError() == 10038
    }
}

pub fn run(web: &str, echo: &str) {
    // the standard library starts Winsock for itself, the direct calls need their own start
    unsafe { WSAStartup(0x0202, &mut [0; 408]) };
    if let Err(e) = outside(web.parse().unwrap_or(0), echo.parse().unwrap_or(0)) {
        println!("net outside: {e}");
    }
    for (what, here) in [("loop4", "127.0.0.1"), ("loop6", "::1")] {
        match loopback(here) {
            Ok(ok) => said(what, ok),
            Err(e) => println!("net {what}: {e}"),
        }
    }
    match modes() {
        Ok(ok) => said("modes", ok),
        Err(e) => println!("net modes: {e}"),
    }
    said("names", names());
    said("select", unsafe { selecting() });
    said("events", unsafe { events() });
    said("hostile", unsafe { hostile() });
    said("details", unsafe { details() });
    said("wakes", unsafe { wakes() });
    match bulk() {
        Ok(ok) => said("bulk", ok),
        Err(e) => println!("net bulk: {e}"),
    }
    crate::netasync::run(web);
    // last: it closes every socket
    said("cleanup", unsafe { cleanup() });
}

/// One connection from the network: `ping` is answered with `pong`.
pub fn serve(port: &str) {
    let answer = || -> std::io::Result<()> {
        let listener = TcpListener::bind(("0.0.0.0", port.parse().unwrap_or(0)))?;
        println!("net listening");
        // a caller that gave up before it was answered leaves a connection behind that has closed by now
        loop {
            let (mut peer, from) = listener.accept()?;
            peer.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut line = [0u8; 5];
            if peer.read_exact(&mut line).is_err() || &line != b"ping\n" {
                continue;
            }
            // one that still waits for its answer sends nothing more
            peer.set_read_timeout(Some(Duration::from_millis(500)))?;
            if peer.read(&mut line).is_err_and(|e| e.kind() == ErrorKind::TimedOut) {
                peer.write_all(b"pong\n")?;
                println!("net served {}", from.ip());
                return Ok(());
            }
        }
    };
    if let Err(e) = answer() {
        println!("net serve failed: {:?}", e.raw_os_error());
    }
}
