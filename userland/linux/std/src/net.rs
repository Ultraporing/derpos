//! Sockets and what `ps` and `df` read, checked from inside: `sockets <tcp port> <udp port>` (a web server and a UDP
//! echo on the host of the test machine), `unixsock` and `procs`.

use std::ffi::{c_char, c_void};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, address: *const c_void, length: u32) -> i32;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn getppid() -> i32;
    fn getpid() -> i32;
    fn statfs(path: *const c_char, buffer: *mut u64) -> i32;
    fn syscall(number: i64, ...) -> i64;
    fn pause() -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn _exit(code: i32) -> !;
    fn epoll_create1(flags: i32) -> i32;
    fn epoll_ctl(epoll: i32, op: i32, fd: i32, event: *mut u32) -> i32;
    fn epoll_wait(epoll: i32, events: *mut u32, max: i32, timeout: i32) -> i32;
    fn close(fd: i32) -> i32;
}

fn check(name: &str, ok: std::io::Result<bool>) {
    match ok {
        Ok(true) => println!("{name} ok"),
        Ok(false) => println!("{name} wrong"),
        Err(e) => println!("{name} failed: {e}"),
    }
}

/// The server's address, as the test machine sees its host.
const HOST: &str = "10.0.2.2";

pub fn sockets(web: u16, echo: u16) {
    check("tcp", page(web));
    check("udp", udp(echo));
    check("refused", Ok(TcpStream::connect(("127.0.0.1", web)).is_err()));
    // no server sockets on the network
    check("listen", Ok(TcpListener::bind("0.0.0.0:8080").is_err()));
    check("hostile", Ok(hostile()));
}

fn page(port: u16) -> std::io::Result<bool> {
    let mut stream = TcpStream::connect((HOST, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(b"GET /big.txt HTTP/1.0\r\nHost: test\r\n\r\n")?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    println!("tcp: {} bytes, peer {}", answer.len(), stream.peer_addr()?);
    Ok(answer.starts_with(b"HTTP/1.") && answer.len() > 60_000)
}

fn udp(port: u16) -> std::io::Result<bool> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let too_long = socket.send_to(&[0; 4000], (HOST, port)).is_err();
    socket.send_to(b"datagram", (HOST, port))?;
    let mut buffer = [0u8; 64];
    let (n, from) = socket.recv_from(&mut buffer)?;
    socket.set_nonblocking(true)?;
    let empty = socket.recv(&mut buffer).is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
    // the port is this socket's alone until it is closed
    let taken = socket.local_addr()?.port();
    let second = UdpSocket::bind(("0.0.0.0", taken)).is_err_and(|e| e.kind() == ErrorKind::AddrInUse);
    let edge = edge(&socket, port)?;
    drop(socket);
    let again = UdpSocket::bind(("0.0.0.0", taken)).is_ok();
    Ok(too_long && &buffer[..n] == b"datagram" && from.port() == port && empty && second && edge && again)
}

/// An edge triggered epoll reports every datagram that arrives, also while earlier ones are not read.
fn edge(socket: &UdpSocket, port: u16) -> std::io::Result<bool> {
    const IN_EDGE: u32 = 1 | 1 << 31;
    let epoll = unsafe { epoll_create1(0) };
    let mut event = [IN_EDGE, 0, 0];
    let added = unsafe { epoll_ctl(epoll, 1, socket.as_raw_fd(), event.as_mut_ptr()) } == 0;
    let mut wait = |ms: i32| unsafe { epoll_wait(epoll, event.as_mut_ptr(), 1, ms) };
    socket.send_to(b"one", (HOST, port))?;
    let first = wait(5000) == 1 && wait(0) == 0;
    socket.send_to(b"two", (HOST, port))?;
    let second = wait(5000) == 1;
    unsafe { close(epoll) };
    Ok(added && first && second)
}

/// Pointers and lengths that are wrong are refused.
fn hostile() -> bool {
    unsafe {
        let fd = socket(2, 1, 0);
        let bad = connect(fd, 8 as *const c_void, 16) == -1 && connect(fd, [0u64; 2].as_ptr().cast(), 4000) == -1;
        let none = connect(1000, [0u64; 2].as_ptr().cast(), 16) == -1;
        // raw sockets are not there
        fd >= 0 && bad && none && socket(2, 3, 1) == -1 && socket(10, 1, 0) == -1
    }
}

pub fn unix() {
    check("unix", named());
    check("unix fork", across_fork());
}

fn named() -> std::io::Result<bool> {
    let listener = UnixListener::bind("/tmp/s")?;
    let again = UnixListener::bind("/tmp/s").is_err();
    let mut client = UnixStream::connect("/tmp/s")?;
    client.write_all(b"hello")?;
    let (mut server, _) = listener.accept()?;
    let mut got = [0u8; 5];
    server.read_exact(&mut got)?;
    // a socket stays one with its writing side shut: the other side sees the end, and it still receives
    client.shutdown(Shutdown::Write)?;
    let shut = server.read(&mut got.clone())? == 0 && client.write(b"x").is_err();
    server.write_all(b"world")?;
    drop(server);
    let mut answer = String::new();
    client.read_to_string(&mut answer)?;
    drop(listener);
    let refused = UnixStream::connect("/tmp/s").is_err();
    std::fs::remove_file("/tmp/s")?;
    let gone = UnixStream::connect("/tmp/s").is_err();
    Ok(again && shut && refused && gone && &got == b"hello" && answer == "world")
}

fn across_fork() -> std::io::Result<bool> {
    let listener = UnixListener::bind("/tmp/f")?;
    let child = unsafe { fork() };
    if child == 0 {
        let sent = UnixStream::connect("/tmp/f").and_then(|mut s| s.write_all(b"child"));
        unsafe { _exit(sent.is_err() as i32) }
    }
    let (mut server, _) = listener.accept()?;
    let mut got = String::new();
    server.read_to_string(&mut got)?;
    let mut status = 0;
    unsafe { waitpid(child, &mut status, 0) };
    Ok(got == "child" && status == 0)
}

pub fn procs() {
    check("ps", process_list());
    check("statfs", Ok(volume_size()));
    check("mounts", mounts());
}

fn process_list() -> std::io::Result<bool> {
    let child = unsafe { fork() };
    if child == 0 {
        let parent = unsafe { getppid() };
        unsafe { pause() };
        unsafe { _exit(parent) }
    }
    let (me, mut names) = (unsafe { getpid() }, Vec::new());
    for entry in std::fs::read_dir("/proc")? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.parse::<i32>().is_ok() {
            names.push(name);
        }
    }
    let stat = std::fs::read_to_string(format!("/proc/{child}/stat"))?;
    let status = std::fs::read_to_string(format!("/proc/{child}/status"))?;
    let command = std::fs::read(format!("/proc/{child}/cmdline"))?;
    unsafe { kill(child, 9) };
    let mut ended = 0;
    unsafe { waitpid(child, &mut ended, 0) };
    let gone = std::fs::read(format!("/proc/{child}/stat")).is_err();
    Ok(names.len() == 2
        && names.contains(&me.to_string())
        && stat.starts_with(&format!("{child} ("))
        && status.contains(&format!("PPid:\t{me}\n"))
        && command.split(|&b| b == 0).any(|w| w == b"procs")
        && gone)
}

fn volume_size() -> bool {
    let mut raw = [0u64; 15];
    let ok = unsafe { statfs(c"/".as_ptr(), raw.as_mut_ptr()) } == 0;
    println!("statfs: type {:x}, {} blocks of {}, {} free", raw[0], raw[2], raw[1], raw[3]);
    // the call itself: the C library would write to the buffer first
    let bad = unsafe { syscall(137, c"/".as_ptr(), 8usize) } == -1;
    ok && bad && raw[2] > 0 && raw[3] > 0 && raw[3] <= raw[2]
}

fn mounts() -> std::io::Result<bool> {
    let list = std::fs::read_to_string("/proc/mounts")?;
    let info = std::fs::read_to_string("/proc/self/mountinfo")?;
    print!("{list}");
    Ok(list.lines().any(|l| l.split(' ').nth(1) == Some("/")) && info.contains(" / / "))
}
