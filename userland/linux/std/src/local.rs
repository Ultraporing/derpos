//! Loopback, IPv6, netlink (through `getifaddrs`) and the temporary folder, checked from inside: `loopback` and
//! `tmpstat`. Nothing here needs `--listen`.

use std::ffi::{CStr, c_char, c_void};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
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
    check("loop refused", Ok(refused()));
    check("loop netlink", Ok(interfaces()));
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
            let entry = &*at;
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
