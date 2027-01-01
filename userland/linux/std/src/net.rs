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

pub fn sockets(web: u16, echo: u16, sink: u16) {
    if sink != 0 {
        check("writer", writer(sink));
    }
    check("tcp", page(web));
    check("udp", udp(echo));
    check("refused", Ok(TcpStream::connect(("127.0.0.1", web)).is_err()));
    // low ports of the network are not for programs, and it is bound to all addresses or this machine's own one
    check("listen", Ok(TcpListener::bind("0.0.0.0:80").is_err() && TcpListener::bind("10.0.2.99:8081").is_err()));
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

/// An edge triggered epoll tells a writer that found the buffer full when the peer has made room, although nothing
/// arrives from it. The server reads nothing for eight seconds.
fn writer(port: u16) -> std::io::Result<bool> {
    const OUT_EDGE: u32 = 4 | 1 << 31;
    let mut stream = TcpStream::connect((HOST, port))?;
    stream.set_nonblocking(true)?;
    let epoll = unsafe { epoll_create1(0) };
    let mut event = [OUT_EDGE, 0, 0];
    let added = unsafe { epoll_ctl(epoll, 1, stream.as_raw_fd(), event.as_mut_ptr()) } == 0;
    let mut wait = |ms: i32| unsafe { epoll_wait(epoll, event.as_mut_ptr(), 1, ms) };
    let first = wait(5000) == 1;
    let data = [b'w'; 1 << 16];
    let start = std::time::Instant::now();
    let mut full = false;
    while !full && start.elapsed() < Duration::from_secs(4) {
        full = stream.write(&data).is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
    }
    // the room is there before the next look, which has not seen the buffer full: only the progress tells
    std::thread::sleep(Duration::from_secs(12));
    let told = full && wait(5000) == 1;
    unsafe { close(epoll) };
    Ok(added && first && told)
}

/// Pointers and lengths that are wrong are refused.
fn hostile() -> bool {
    unsafe {
        let fd = socket(2, 1, 0);
        let bad = connect(fd, 8 as *const c_void, 16) == -1 && connect(fd, [0u64; 2].as_ptr().cast(), 4000) == -1;
        let none = connect(1000, [0u64; 2].as_ptr().cast(), 16) == -1;
        // raw sockets other than ping's are not there
        fd >= 0 && bad && none && socket(2, 3, 6) == -1 && socket(9, 1, 0) == -1
    }
}

/// Waits on `port` for a `ping` from the network and answers it.
pub fn serve(port: u16) {
    check("inbound udp", Ok(UdpSocket::bind(("0.0.0.0", port)).is_ok()));
    check("dual", dual(port + 2));
    check("serve", answer(port));
}

/// A server asking for IPv6 takes IPv4 too: over loopback it is reached by both.
fn dual(port: u16) -> std::io::Result<bool> {
    let listener = TcpListener::bind(("::", port))?;
    let mut fine = true;
    for (to, seen) in [("127.0.0.1", "::ffff:127.0.0.1"), ("::1", "::1")] {
        let mut client = TcpStream::connect((to, port))?;
        let (mut server, peer) = listener.accept()?;
        client.write_all(b"x")?;
        let mut got = [0u8; 1];
        server.read_exact(&mut got)?;
        fine &= peer.is_ipv6() && peer.ip().to_string() == seen && &got == b"x";
    }
    Ok(fine)
}

fn answer(port: u16) -> std::io::Result<bool> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    let taken = TcpListener::bind(("0.0.0.0", port)).is_err();
    println!("serve: listening on {}", listener.local_addr()?);
    // a caller that gave up before it was answered leaves an empty connection behind
    loop {
        let (mut stream, peer) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut line = [0u8; 5];
        // and one that gave up after it had written has closed by now: its answer would reach nobody
        if stream.read_exact(&mut line).is_ok() && &line == b"ping\n" && !closed(&stream)? {
            stream.write_all(b"pong\n")?;
            let local = stream.local_addr()?.port();
            println!("serve: asked by {peer}");
            return Ok(taken && local == port && !peer.ip().is_loopback() && peer.port() != 0);
        }
    }
}

/// Has the peer closed its side? A caller that still waits for the answer has not.
fn closed(stream: &TcpStream) -> std::io::Result<bool> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    Ok(stream.peek(&mut [0]).is_ok_and(|n| n == 0))
}

pub fn unix() {
    check("unix", named());
    check("unix fork", across_fork());
    check("unix passing", passing());
    check("unix passing refused", Ok(passing_refused()));
}

/// `struct msghdr` with one vector and room for control data.
#[repr(C)]
struct Message {
    name: usize,
    name_length: u32,
    vectors: *mut [usize; 2],
    vector_count: usize,
    control: *mut u64,
    control_length: usize,
    flags: u32,
}

unsafe extern "C" {
    fn sendmsg(fd: i32, message: *const Message, flags: i32) -> isize;
    fn recvmsg(fd: i32, message: *mut Message, flags: i32) -> isize;
    fn socketpair(domain: i32, kind: i32, protocol: i32, fds: *mut i32) -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn write(fd: i32, data: *const u8, length: usize) -> isize;
    fn read(fd: i32, data: *mut u8, length: usize) -> isize;
}

/// Sends one byte with the descriptors over `socket`.
fn pass(socket: i32, fds: &[i32]) -> bool {
    let mut byte = [b'x'];
    let mut vector = [byte.as_mut_ptr() as usize, 1];
    let mut control = vec![0u64; 2 + fds.len().div_ceil(2)];
    control[0] = 16 + 4 * fds.len() as u64;
    control[1] = 1 | 1 << 32; // SOL_SOCKET, SCM_RIGHTS
    for (i, &fd) in fds.iter().enumerate() {
        control[2 + i / 2] |= (fd as u64) << (32 * (i % 2));
    }
    let message = Message {
        name: 0,
        name_length: 0,
        vectors: &mut vector,
        vector_count: 1,
        control: control.as_mut_ptr(),
        control_length: control[0] as usize,
        flags: 0,
    };
    unsafe { sendmsg(socket, &message, 0) == 1 }
}

/// Receives up to 8 bytes; the descriptors that came with them, and the message flags.
fn take(socket: i32, room: usize) -> (isize, Vec<i32>, u32) {
    let mut bytes = [0u8; 8];
    let mut vector = [bytes.as_mut_ptr() as usize, bytes.len()];
    let mut control = [0u64; 8];
    let mut message = Message {
        name: 0,
        name_length: 0,
        vectors: &mut vector,
        vector_count: 1,
        control: control.as_mut_ptr(),
        control_length: room,
        flags: 0,
    };
    let n = unsafe { recvmsg(socket, &mut message, 0) };
    let count = if message.control_length >= 16 { (control[0] as usize - 16) / 4 } else { 0 };
    let fds = (0..count).map(|i| (control[2 + i / 2] >> (32 * (i % 2))) as i32).collect();
    (n, fds, message.flags)
}

fn passing() -> std::io::Result<bool> {
    let (mut ends, mut piped) = ([0i32; 2], [0i32; 2]);
    unsafe {
        if socketpair(1, 1, 0, ends.as_mut_ptr()) != 0 || pipe(piped.as_mut_ptr()) != 0 {
            return Ok(false);
        }
    }
    let child = unsafe { fork() };
    if child == 0 {
        // the child hands the write end of its pipe to the parent, with what was sent before it kept apart
        let sent = unsafe { write(ends[1], b"ab".as_ptr(), 2) } == 2 && pass(ends[1], &[piped[1], piped[1]]);
        unsafe { _exit(!sent as i32) }
    }
    let mut status = 0;
    unsafe { waitpid(child, &mut status, 0) };
    unsafe { close(piped[1]) };
    let (before, none, _) = take(ends[0], 64);
    let (with, fds, _) = take(ends[0], 64);
    let mut got = [0u8; 3];
    let wrote = fds.len() == 2 && unsafe { write(fds[0], b"hi".as_ptr(), 2) } == 2;
    let read_back = unsafe { read(piped[0], got.as_mut_ptr(), 3) } == 2 && &got[..2] == b"hi";
    fds.iter().for_each(|&fd| unsafe { _ = close(fd) });
    // the last writer is gone once the passed copies are closed
    let end = unsafe { read(piped[0], got.as_mut_ptr(), 3) } == 0;
    // no room for the second descriptor: it is closed, and the message says so
    let cut = pass(ends[1], &[piped[0], piped[0]]) && {
        let (_, fds, flags) = take(ends[0], 20);
        fds.iter().for_each(|&fd| unsafe { _ = close(fd) });
        fds.len() == 1 && flags & 8 != 0
    };
    unsafe {
        close(ends[0]);
        close(ends[1]);
        close(piped[0]);
    }
    Ok(status == 0 && before == 2 && none.is_empty() && with == 1 && wrote && read_back && end && cut)
}

/// What would keep itself alive is refused, as are too many and descriptors that are not there.
fn passing_refused() -> bool {
    let (mut a, mut b) = ([0i32; 2], [0i32; 2]);
    unsafe {
        if socketpair(1, 1, 0, a.as_mut_ptr()) != 0 || socketpair(1, 1, 0, b.as_mut_ptr()) != 0 {
            return false;
        }
    }
    // a socket into its own connection, and two that would carry each other
    let own = !pass(a[0], &[a[1]]) && !pass(a[0], &[a[0]]);
    let each_other = pass(a[0], &[b[1]]) && !pass(b[0], &[a[1]]);
    let missing = !pass(a[0], &[900]);
    let listener = UnixListener::bind("/tmp/p").is_ok_and(|l| !pass(a[0], &[l.as_raw_fd()]));
    let many = !pass(a[0], &[1; 254]);
    for fd in a.into_iter().chain(b) {
        unsafe { close(fd) };
    }
    let all = own && each_other && missing && listener && many;
    if !all {
        println!("passing: own {own} each other {each_other} missing {missing} listener {listener} many {many}");
    }
    all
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
    check("access", Ok(access_read_only()));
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

/// Asking to write on the read-only system volume says so (EROFS), and not in the temporary folder.
fn access_read_only() -> bool {
    unsafe extern "C" {
        fn access(path: *const c_char, mode: i32) -> i32;
    }
    let refused = unsafe { access(c"/".as_ptr(), 2) };
    let error = std::io::Error::last_os_error().raw_os_error();
    let _ = std::fs::write("/tmp/w", b"x");
    let (read, tmp) = unsafe { (access(c"/".as_ptr(), 4), access(c"/tmp/w".as_ptr(), 2)) };
    let all = refused == -1 && error == Some(30) && read == 0 && tmp == 0;
    if !all {
        println!("access: write {refused} ({error:?}), read {read}, /tmp {tmp}");
    }
    all
}

fn mounts() -> std::io::Result<bool> {
    let list = std::fs::read_to_string("/proc/mounts")?;
    let info = std::fs::read_to_string("/proc/self/mountinfo")?;
    print!("{list}");
    Ok(list.lines().any(|l| l.split(' ').nth(1) == Some("/")) && info.contains(" / / "))
}
