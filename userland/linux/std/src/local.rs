//! Loopback, IPv6, netlink (through `getifaddrs`) and the temporary folder, checked from inside: `loopback` and
//! `tmpstat`. Nothing here needs `--listen`.

use std::ffi::{CStr, c_char, c_void};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

fn check(name: &str, ok: std::io::Result<bool>) {
    match ok {
        Ok(true) => println!("{name} ok"),
        Ok(false) => println!("{name} wrong"),
        Err(e) => println!("{name} failed: {e}"),
    }
}

pub fn run() {
    check("loop tcp4", tcp("127.0.0.1:0"));
    check("loop tcp6", tcp("[::1]:0"));
    check("loop udp4", udp("127.0.0.1:0"));
    check("loop udp6", udp("[::1]:0"));
    check("loop sized", sized());
    check("loop copies", copies());
    check("loop sender", sender());
    check("loop refused", Ok(refused()));
    check("loop netlink", Ok(interfaces()));
    check("loop routes", Ok(routes()));
    check("loop hostile", Ok(hostile()));
    check("loop outside", nobody_from_outside());
}

/// A server in a thread and a client, with the addresses both see, and the end of the stream.
fn tcp(address: &str) -> std::io::Result<bool> {
    let listener = TcpListener::bind(address)?;
    let at = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<SocketAddr> {
        let (mut stream, peer) = listener.accept()?;
        let mut all = String::new();
        stream.read_to_string(&mut all)?;
        stream.write_all(all.to_uppercase().as_bytes())?;
        Ok(if stream.local_addr()? == at { peer } else { stream.local_addr()? })
    });
    let mut client = TcpStream::connect(at)?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.set_nodelay(true)?;
    let (own, peer) = (client.local_addr()?, client.peer_addr()?);
    client.write_all(b"loopback")?;
    client.shutdown(Shutdown::Write)?;
    let mut answer = String::new();
    client.read_to_string(&mut answer)?;
    let seen = server.join().map_err(|_| std::io::Error::other("server"))??;
    // the port is free again once its listener is closed
    let again = TcpListener::bind(at).is_ok() && TcpStream::connect(at).is_err();
    Ok(answer == "LOOPBACK" && peer == at && seen == own && own.ip() == at.ip() && at.port() != 0 && again)
}

fn udp(address: &str) -> std::io::Result<bool> {
    let (server, client) = (UdpSocket::bind(address)?, UdpSocket::bind(address)?);
    let at = server.local_addr()?;
    let taken = UdpSocket::bind(at).is_err_and(|e| e.kind() == ErrorKind::AddrInUse);
    server.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.connect(at)?;
    client.send(b"question")?;
    let mut buffer = [0u8; 16];
    let (n, from) = server.recv_from(&mut buffer)?;
    server.send_to(&buffer[..n], from)?;
    let m = client.recv(&mut buffer)?;
    // no more than 16 datagrams wait at one socket
    for _ in 0..40 {
        client.send(b"x")?;
    }
    server.set_nonblocking(true)?;
    let waiting = std::iter::from_fn(|| server.recv(&mut buffer).ok()).count();
    // a socket of this machine only reaches nothing else
    let outside = server.send_to(b"x", ("10.0.2.2", 9)).is_err();
    Ok(taken && from == client.local_addr()? && m == 8 && waiting == 16 && outside)
}

/// SO_RCVTIMEO on both ends, MSG_PEEK and MSG_WAITALL, and recvmsg with an empty vector at no address.
fn sized() -> std::io::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut client = TcpStream::connect(listener.local_addr()?)?;
    let (mut taken, _) = listener.accept()?;
    let mut buffer = [0u8; 8];
    let late = |s: &mut TcpStream| {
        s.set_read_timeout(Some(Duration::from_millis(100)))?;
        std::io::Result::Ok(s.read(&mut [0; 1]).is_err_and(|e| e.kind() == ErrorKind::WouldBlock))
    };
    let timed = late(&mut client)? && late(&mut taken)?;
    client.write_all(b"half")?;
    // PEEK leaves the bytes there
    let peeked = taken.peek(&mut buffer)? == 4 && &buffer[..4] == b"half";
    taken.set_read_timeout(Some(Duration::from_secs(5)))?;
    let second = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        client.write_all(b"full").map(|()| client)
    });
    // MSG_WAITALL
    let got = unsafe { recv(taken.as_raw_fd(), buffer.as_mut_ptr(), 8, 0x100) };
    let _client = second.join().map_err(|_| std::io::Error::other("sender"))??;
    let whole = got == 8 && &buffer == b"halffull";
    // MSG_PEEK | MSG_TRUNC with a vector of no length, as `ip` asks for a size
    let udp = UdpSocket::bind("127.0.0.1:0")?;
    udp.send_to(b"sizing", udp.local_addr()?)?;
    let mut vector = [0usize; 2];
    let mut message = [0usize; 7];
    (message[2], message[3]) = (vector.as_mut_ptr() as usize, 1);
    let size = unsafe { recvmsg(udp.as_raw_fd(), message.as_mut_ptr(), 0x22) };
    Ok(timed && peeked && whole && size == 6)
}

/// A copy of a socket's descriptor, made before `connect`, is connected with it.
fn copies() -> std::io::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut address = [0u8; 16];
    address[0] = 2;
    address[2..4].copy_from_slice(&listener.local_addr()?.port().to_be_bytes());
    address[4..8].copy_from_slice(&[127, 0, 0, 1]);
    let fd = unsafe { socket(2, 1, 0) };
    let copy = unsafe { dup(fd) };
    let connected = unsafe { connect(fd, address.as_ptr().cast(), 16) } == 0;
    let (mut taken, _) = listener.accept()?;
    let sent = unsafe { send(copy, b"copy".as_ptr(), 4, 0) } == 4;
    unsafe { close(fd) };
    let mut buffer = [0u8; 4];
    taken.read_exact(&mut buffer)?;
    // the last copy closes the connection
    unsafe { close(copy) };
    Ok(connected && sent && &buffer == b"copy" && taken.read(&mut buffer)? == 0)
}

/// A datagram names the address its sender is bound to.
fn sender() -> std::io::Result<bool> {
    let server = UdpSocket::bind("127.0.0.2:0")?;
    let client = UdpSocket::bind("127.0.0.3:0")?;
    server.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.connect(server.local_addr()?)?;
    client.send(b"who")?;
    let mut buffer = [0u8; 8];
    let (n, from) = server.recv_from(&mut buffer)?;
    server.send_to(&buffer[..n], from)?;
    Ok(from == client.local_addr()? && client.recv(&mut buffer)? == 3)
}

fn refused() -> bool {
    let kind = |a: &str| TcpStream::connect(a).err().map(|e| e.kind());
    // no listener, another address family's listener, IPv6 beyond this machine
    let v4 = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr());
    let other = v4.is_ok_and(|a| TcpStream::connect((Ipv6Addr::LOCALHOST, a.port())).is_err());
    kind("127.0.0.1:1") == Some(ErrorKind::ConnectionRefused)
        && kind("[::1]:1") == Some(ErrorKind::ConnectionRefused)
        && kind("[2001:db8::1]:80") == Some(ErrorKind::NetworkUnreachable)
        && other
        && TcpListener::bind("192.0.2.1:8000").is_err()
        && TcpListener::bind("[2001:db8::1]:8000").is_err()
}

#[repr(C)]
struct Interface {
    next: *const Interface,
    name: *const c_char,
    flags: u32,
    address: *const u8,
    netmask: *const u8,
}

unsafe extern "C" {
    fn getifaddrs(list: *mut *const Interface) -> i32;
    fn freeifaddrs(list: *const Interface);
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, address: *const c_void, length: u32) -> i32;
    fn send(fd: i32, data: *const u8, length: usize, flags: i32) -> isize;
    fn recv(fd: i32, data: *mut u8, length: usize, flags: i32) -> isize;
    fn close(fd: i32) -> i32;
    fn dup(fd: i32) -> i32;
    fn recvmsg(fd: i32, message: *mut usize, flags: i32) -> isize;
}

/// What `ip addr` would show, from the C library's netlink dump.
fn interfaces() -> bool {
    let mut list = std::ptr::null();
    if unsafe { getifaddrs(&mut list) } != 0 {
        return false;
    }
    let mut found = Vec::new();
    let mut at = list;
    while !at.is_null() {
        // SAFETY: a list of getifaddrs; an address is a sockaddr_in or sockaddr_in6 of its family
        unsafe {
            let Some(entry) = at.as_ref() else { break };
            let name = CStr::from_ptr(entry.name).to_string_lossy().into_owned();
            if !entry.address.is_null() {
                let ip = match entry.address.cast::<u16>().read_unaligned() {
                    2 => Ipv4Addr::from(entry.address.add(4).cast::<[u8; 4]>().read_unaligned()).to_string(),
                    10 => Ipv6Addr::from(entry.address.add(8).cast::<[u8; 16]>().read_unaligned()).to_string(),
                    _ => String::new(),
                };
                found.push(format!("{name} {ip}"));
            }
            at = entry.next;
        }
    }
    unsafe { freeifaddrs(list) };
    println!("interfaces: {}", found.join(", "));
    ["lo 127.0.0.1", "lo ::1", "eth0 10.0.2.15"].iter().all(|w| found.iter().any(|f| f == w))
}

/// What `ip route` would show: an RTM_GETROUTE dump of the IPv4 routes, as iproute2 asks.
fn routes() -> bool {
    let mut request = [0u8; 28];
    request[..4].copy_from_slice(&28u32.to_le_bytes());
    request[4] = 26; // RTM_GETROUTE
    request[6..8].copy_from_slice(&0x301u16.to_le_bytes()); // request, dump
    request[16] = 2; // AF_INET
    let mut answer = [0u8; 1024];
    // SAFETY: the buffers have the lengths that are passed
    let n = unsafe {
        let fd = socket(16, 3, 0);
        send(fd, request.as_ptr(), request.len(), 0);
        let n = recv(fd, answer.as_mut_ptr(), answer.len(), 0x40);
        close(fd);
        n
    };
    let mut found = Vec::new();
    let mut rest = &answer[..n.max(0) as usize];
    while rest.len() >= 28 {
        let length = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        if length < 28 || length > rest.len() || rest[4] != 24 {
            return false;
        }
        let mut route = format!("/{}", rest[17]);
        let mut attributes = &rest[28..length];
        while attributes.len() >= 8 {
            let size = u16::from_le_bytes([attributes[0], attributes[1]]) as usize;
            let value: [u8; 4] = attributes[4..8].try_into().unwrap();
            match attributes[2] {
                1 => route += &format!(" to {}", Ipv4Addr::from(value)),
                4 => route += &format!(" dev {}", u32::from_le_bytes(value)),
                5 => route += &format!(" via {}", Ipv4Addr::from(value)),
                7 => route += &format!(" src {}", Ipv4Addr::from(value)),
                _ => {}
            }
            attributes = attributes.get(size.max(4).next_multiple_of(4)..).unwrap_or(&[]);
        }
        found.push(route);
        rest = &rest[length.next_multiple_of(4).min(rest.len())..];
    }
    println!("routes: {}", found.join(", "));
    found == ["/0 via 10.0.2.2 dev 2", "/24 to 10.0.2.0 src 10.0.2.15 dev 2"]
}

/// A server on loopback that sends one client, maybe of another run, a file of the system (`lend`).
pub fn lend(port: u16) {
    check("lend", lend_one(port));
}

fn lend_one(port: u16) -> std::io::Result<bool> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    listener.set_nonblocking(true)?;
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end {
        if let Ok((mut stream, _)) = listener.accept() {
            stream.set_nonblocking(false)?;
            stream.write_all(&std::fs::read("/etc/os-release")?)?;
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("lend: nobody came");
    Ok(true)
}

/// Fetches what `lend` of another run gives; tries for some seconds while nothing answers.
pub fn borrow(port: u16) {
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(mut stream) => {
                let mut text = String::new();
                let read = stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .and_then(|()| stream.read_to_string(&mut text));
                return match read {
                    Ok(_) => println!("borrow got {}", text.trim()),
                    Err(e) => println!("borrow failed: {e}"),
                };
            }
            Err(e) if Instant::now() >= end => {
                return println!("borrow refused: {}", e.kind() == ErrorKind::ConnectionRefused);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Short addresses and netlink requests with wrong lengths are refused or ignored.
fn hostile() -> bool {
    unsafe {
        let fd = socket(10, 1, 0);
        let mut short = [0u8; 28];
        short[0] = 10;
        let bad = connect(fd, short.as_ptr().cast(), 16) == -1 && connect(fd, 8 as *const c_void, 28) == -1;
        close(fd);
        let netlink = socket(16, 3, 0);
        let mut request = [0u8; 16];
        request[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let sent = send(netlink, request.as_ptr(), 16, 0) == 16 && send(netlink, 8 as *const u8, 16, 0) == -1;
        let mut answer = [0u8; 64];
        let none = recv(netlink, answer.as_mut_ptr(), 64, 0x40) == -1;
        // something that would change the system
        request[..4].copy_from_slice(&16u32.to_le_bytes());
        request[4] = 16; // RTM_NEWLINK
        let told = send(netlink, request.as_ptr(), 16, 0) == 16
            && recv(netlink, answer.as_mut_ptr(), 64, 0x40) == 36
            && answer[4] == 2
            && answer[16..20] == (-95i32).to_le_bytes();
        close(netlink);
        fd >= 0 && bad && sent && none && told && socket(16, 3, 9) == -1
    }
}

/// A listener on loopback gets no connection from the network, whatever knocks at this port of the machine.
fn nobody_from_outside() -> std::io::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:8080")?;
    listener.set_nonblocking(true)?;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        if listener.accept().is_ok() {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}

/// The temporary folder is there also when the system's volume has none.
pub fn tmpstat() {
    let listed = std::fs::read_dir("/").is_ok_and(|all| all.filter_map(Result::ok).any(|e| e.file_name() == "tmp"));
    check("tmpstat", Ok(std::fs::metadata("/tmp").is_ok_and(|m| m.is_dir()) && listed));
}
