//! `ping`: ping sockets (datagram and raw, ICMP and ICMPv6) and the real time timer (`alarm`, `setitimer`) that ping
//! programs run on. Needs a network card with an address for the gateway's answers.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn sendto(fd: i32, data: *const u8, length: usize, flags: i32, to: *const c_void, size: u32) -> isize;
    fn recvfrom(fd: i32, data: *mut u8, length: usize, flags: i32, from: *mut u8, size: *mut u32) -> isize;
    fn getsockname(fd: i32, address: *mut u8, size: *mut u32) -> i32;
    fn setsockopt(fd: i32, level: i32, option: i32, value: *const c_void, size: u32) -> i32;
    fn close(fd: i32) -> i32;
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    fn alarm(seconds: u32) -> u32;
    fn setitimer(which: i32, new: *const [i64; 4], old: *mut [i64; 4]) -> i32;
    fn getitimer(which: i32, value: *mut [i64; 4]) -> i32;
    fn pause() -> i32;
    fn connect(fd: i32, address: *const c_void, length: u32) -> i32;
    fn ioctl(fd: i32, request: i32, ...) -> i32;
    fn poll(fds: *mut [u32; 2], count: u64, timeout: i32) -> i32;
    fn nanosleep(time: *const [i64; 2], left: *mut [i64; 2]) -> i32;
}

static RINGS: AtomicU32 = AtomicU32::new(0);

extern "C" fn rang(_: i32) {
    RINGS.fetch_add(1, Ordering::SeqCst);
}

fn say(name: &str, ok: bool) {
    println!("ping {name} {}", if ok { "ok" } else { "wrong" });
}

/// `struct sockaddr_in`.
fn v4(ip: [u8; 4]) -> [u8; 16] {
    let mut address = [0u8; 16];
    address[0] = 2;
    address[4..8].copy_from_slice(&ip);
    address
}

/// `struct sockaddr_in6` of `::1` or, with `far`, of an address elsewhere.
fn v6(far: bool) -> [u8; 28] {
    let mut address = [0u8; 28];
    address[0] = 10;
    address[23] = 1;
    if far {
        address[8] = 0xFD;
    }
    address
}

/// An echo request with `id`, `sequence` and 56 bytes; the sum is the kernel's work for a datagram socket.
fn request(kind: u8, id: u16, sequence: u16) -> [u8; 64] {
    let mut message = [0u8; 64];
    message[0] = kind;
    message[4..6].copy_from_slice(&id.to_be_bytes());
    message[6..8].copy_from_slice(&sequence.to_be_bytes());
    for (i, byte) in message.iter_mut().enumerate().skip(8) {
        *byte = i as u8;
    }
    message
}

fn send(fd: i32, message: &[u8], to: &[u8]) -> isize {
    unsafe { sendto(fd, message.as_ptr(), message.len(), 0, to.as_ptr().cast(), to.len() as u32) }
}

fn receive(fd: i32) -> Option<(Vec<u8>, [u8; 28])> {
    let mut data = [0u8; 2048];
    let (mut from, mut size) = ([0u8; 28], 28u32);
    let n = unsafe { recvfrom(fd, data.as_mut_ptr(), data.len(), 0, from.as_mut_ptr(), &mut size) };
    (n >= 0).then(|| (data[..n as usize].to_vec(), from))
}

fn timeout(fd: i32, seconds: u64) {
    let time = [seconds, 0];
    unsafe { setsockopt(fd, 1, 20, time.as_ptr().cast(), 16) }; // SO_RCVTIMEO
}

/// A datagram socket: the reply carries the socket's port as its identifier.
fn datagram(ip: [u8; 4]) -> bool {
    let fd = unsafe { socket(2, 2, 1) };
    timeout(fd, 3);
    let (mut own, mut size) = ([0u8; 16], 16u32);
    let named = unsafe { getsockname(fd, own.as_mut_ptr(), &mut size) } == 0;
    let mut good = fd >= 0 && named && own[2..4] != [0, 0];
    for sequence in 1..=2 {
        let message = request(8, 0x1234, sequence);
        good &= send(fd, &message, &v4(ip)) == 64;
        good &= receive(fd).is_some_and(|(data, from)| {
            data.len() == 64 && data[0] == 0 && data[4..6] == own[2..4] && data[6..] == message[6..] && from[4..8] == ip
        });
    }
    unsafe { close(fd) };
    good
}

/// A raw socket, as busybox's ping uses it: the whole packet, with the program's own identifier and a right sum.
fn raw(ip: [u8; 4]) -> bool {
    let fd = unsafe { socket(2, 3, 1) };
    timeout(fd, 3);
    let message = request(8, 0xBEEF, 7);
    let sent = fd >= 0 && send(fd, &message, &v4(ip)) == 64;
    let answer = receive(fd).is_some_and(|(data, _)| {
        let sum: u32 = data[20..].chunks(2).map(|c| u32::from(u16::from_be_bytes([c[0], c[1]]))).sum();
        data.len() == 84
            && data[0] == 0x45
            && data[8] > 0
            && data[12..16] == ip
            && data[20] == 0
            && data[24..] == message[4..]
            && (sum & 0xFFFF) + (sum >> 16) == 0xFFFF
    });
    unsafe { close(fd) };
    sent && answer
}

fn ipv6() -> bool {
    let fd = unsafe { socket(10, 2, 58) };
    let message = request(128, 1, 1);
    let sent = fd >= 0 && send(fd, &message, &v6(false)) == 64;
    let answer = receive(fd).is_some_and(|(data, _)| data.len() == 64 && data[0] == 129 && data[8..] == message[8..]);
    let far = send(fd, &message, &v6(true)) == -1;
    unsafe { close(fd) };
    sent && answer && far
}

/// Nothing but echo requests to one machine leaves, and wrong arguments are refused.
fn hostile() -> bool {
    let (datagram, raw) = unsafe { (socket(2, 2, 1), socket(2, 3, 1)) };
    let to = v4([10, 0, 2, 2]);
    let good = request(8, 1, 1);
    // another type, another code, too short, longer than a frame
    let mut reply = good;
    reply[0] = 0;
    let mut code = good;
    code[1] = 1;
    let mut all = [datagram, raw].into_iter().all(|fd| {
        send(fd, &reply, &to) == -1
            && send(fd, &code, &to) == -1
            && send(fd, &good[..7], &to) == -1
            && send(fd, &[8; 1481], &to) == -1
            && send(fd, &good, &v4([255; 4])) == -1
            && send(fd, &good, &v4([224, 0, 0, 1])) == -1
            && send(fd, &good, &to[..3]) == -1
    });
    unsafe {
        all &= sendto(datagram, 8 as *const u8, 64, 0, to.as_ptr().cast(), 16) == -1;
        all &= recvfrom(datagram, 8 as *mut u8, 64, 0x40, std::ptr::null_mut(), std::ptr::null_mut()) == -1;
        all &= recvfrom(datagram, [0u8; 8].as_mut_ptr(), 8, 0x40, std::ptr::null_mut(), std::ptr::null_mut()) == -1;
        // the ICMP of one family with the other, and a raw socket of anything else
        all &= socket(2, 2, 58) == -1 && socket(10, 3, 1) == -1 && socket(2, 3, 255) == -1;
        close(datagram);
        close(raw);
    }
    // the run's sockets are counted
    let many: Vec<i32> = (0..20).map(|_| unsafe { socket(2, 2, 1) }).collect();
    let limited = many.iter().filter(|&&fd| fd >= 0).count() == 16;
    many.iter().for_each(|&fd| unsafe { _ = close(fd) });
    all && limited
}

fn timers() -> bool {
    unsafe { signal(14, rang) };
    let start = Instant::now();
    let first = unsafe { alarm(100) };
    let left = unsafe { alarm(1) };
    unsafe { pause() };
    let once = RINGS.load(Ordering::SeqCst) == 1 && start.elapsed().as_millis() >= 990 && unsafe { alarm(0) } == 0;
    // every 100 ms, also while the program only computes
    let every = [0, 100_000, 0, 100_000];
    let mut old = [9i64; 4];
    let set = unsafe { setitimer(0, &every, &mut old) } == 0 && old == [0; 4];
    let start = Instant::now();
    while RINGS.load(Ordering::SeqCst) < 4 && start.elapsed().as_secs() < 5 {
        std::hint::spin_loop();
    }
    let repeated = RINGS.load(Ordering::SeqCst) >= 4;
    let mut now = [9i64; 4];
    let got = unsafe { getitimer(0, &mut now) } == 0 && now[..2] == every[..2] && now[2] == 0 && now[3] > 0;
    let stopped = unsafe { setitimer(0, &[0; 4], std::ptr::null_mut()) } == 0;
    let refused = unsafe {
        setitimer(0, &[0, 1_000_000, 0, 1], std::ptr::null_mut()) == -1
            && setitimer(0, &[0, 0, -1, 0], std::ptr::null_mut()) == -1
            && setitimer(1, &every, std::ptr::null_mut()) == -1
            && setitimer(0, 8 as *const [i64; 4], std::ptr::null_mut()) == -1
            && getitimer(0, 8 as *mut [i64; 4]) == -1
            && setitimer(0, &[i64::MAX, 0, i64::MAX, 0], std::ptr::null_mut()) == 0
            && alarm(0) > 0
    };
    let all = first == 0 && left == 100 && once && set && repeated && got && stopped && refused;
    if !all {
        println!("timers: {first} {left} {once} {set} {repeated} {got} {stopped} {refused}");
    }
    all
}

/// What ping programs do before they start: give up privileges and look at their capabilities.
fn privileges() -> bool {
    unsafe extern "C" {
        fn syscall(number: i64, ...) -> i64;
    }
    let mut header = [0x2008_0522u32, 0];
    let mut data = [9u32; 7];
    unsafe {
        let ids = syscall(105, 0) == 0 && syscall(106, 0) == 0 && syscall(117, -1, 0, -1) == 0;
        let other = syscall(105, 1000) == -1 && syscall(119, 0, 5, 0) == -1;
        let got = syscall(125, header.as_mut_ptr(), data.as_mut_ptr()) == 0 && data[0] == u32::MAX && data[6] == 9;
        let set = syscall(126, header.as_mut_ptr(), data.as_ptr()) == 0;
        let bad = syscall(125, 8usize, data.as_mut_ptr()) == -1
            && syscall(125, header.as_mut_ptr(), 8usize) == -1
            && syscall(126, header.as_mut_ptr(), 8usize) == -1;
        // an unknown version is answered with the one to use
        header[0] = 1;
        let version = syscall(126, header.as_mut_ptr(), data.as_ptr()) == -1 && header[0] == 0x2008_0522;
        let unchanged = syscall(105, -1) == -1 && syscall(106, -1) == -1 && syscall(113, -1, -1) == 0;
        ids && other && got && set && bad && version && unchanged
    }
}

/// The socket the handler of `answering` sends its request on.
static LATE: AtomicU32 = AtomicU32::new(0);

extern "C" fn send_late(_: i32) {
    send(LATE.load(Ordering::SeqCst) as i32, &request(8, 1, 1), &v4([127, 0, 0, 1]));
}

/// In 100 ms, once.
fn soon() {
    unsafe { setitimer(0, &[0, 0, 0, 100_000], std::ptr::null_mut()) };
}

/// What signals do to a waiting `recv` and `nanosleep`, and what `poll` and FIONREAD say about a socket.
fn signals() -> bool {
    let fd = unsafe { socket(2, 2, 1) };
    LATE.store(fd as u32, Ordering::SeqCst);
    // `signal` of the C library asks for SA_RESTART: the receive goes on and gets what the handler sent
    unsafe { signal(14, send_late) };
    soon();
    let restarted = receive(fd).is_some_and(|(data, _)| data.len() == 64);
    // with a receive timeout it does not start again
    timeout(fd, 3);
    unsafe { signal(14, rang) };
    soon();
    let interrupted = receive(fd).is_none() && std::io::Error::last_os_error().raw_os_error() == Some(4);
    let mut left = [0i64; 2];
    soon();
    let slept = unsafe { nanosleep(&[5, 0], &mut left) } == -1 && left[0] == 4 && left[1] > 0;
    soon();
    let bad = unsafe { nanosleep(&[5, 0], 8 as *mut [i64; 2]) } == -1;
    let raw = unsafe { socket(2, 3, 1) };
    let message = request(8, 2, 2);
    let mut length = 0i32;
    let sized = send(raw, &message, &v4([127, 0, 0, 1])) == 64
        && unsafe { ioctl(raw, 0x541B, &mut length as *mut i32) } == 0
        && length == 84
        && receive(raw).is_some();
    // a reply of the network is not there for a socket that talks to this machine
    let sent = send(fd, &message, &v4([10, 0, 2, 2])) == 64;
    let mut wanted = [fd as u32, 1];
    let there = unsafe { poll(&mut wanted, 1, 2000) } == 1;
    let to = v4([127, 0, 0, 1]);
    unsafe { connect(fd, to.as_ptr().cast(), 16) };
    wanted = [fd as u32, 1];
    let hidden = unsafe { poll(&mut wanted, 1, 0) } == 0;
    unsafe {
        close(fd);
        close(raw);
    }
    let all = restarted && interrupted && slept && bad && sized && sent && there && hidden;
    if !all {
        println!("signals: {restarted} {interrupted} {slept} {left:?} {bad} {sized} {length} {sent} {there} {hidden}");
    }
    all
}

pub fn run() {
    say("timers", timers());
    say("loopback", datagram([127, 0, 0, 1]) && raw([127, 0, 0, 1]) && ipv6());
    say("network", datagram([10, 0, 2, 2]) && raw([10, 0, 2, 2]));
    say("hostile", hostile());
    say("privileges", privileges());
    say("signals", signals());
}
