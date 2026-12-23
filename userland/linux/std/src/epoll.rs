//! `hello-std epoll`: epoll, eventfd, timerfd, sendfile, pipe2 flags, FIONREAD and F_DUPFD. Runs the same on Linux
//! and on DerpOS.

use std::ffi::{c_char, c_int, c_long, c_void};

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn epoll_create1(flags: c_int) -> c_int;
    fn epoll_ctl(epfd: c_int, op: c_int, fd: c_int, event: *mut [u8; 12]) -> c_int;
    fn epoll_wait(epfd: c_int, events: *mut [u8; 12], max: c_int, timeout: c_int) -> c_int;
    fn eventfd(initial: u32, flags: c_int) -> c_int;
    fn timerfd_create(clock: c_int, flags: c_int) -> c_int;
    fn timerfd_settime(fd: c_int, flags: c_int, new: *const [i64; 4], old: *mut [i64; 4]) -> c_int;
    fn timerfd_gettime(fd: c_int, out: *mut [i64; 4]) -> c_int;
    fn sendfile(out: c_int, input: c_int, offset: *mut i64, count: usize) -> isize;
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn ioctl(fd: c_int, request: u64, ...) -> c_int;
    fn dup3(old: c_int, new: c_int, flags: c_int) -> c_int;
    fn read(fd: c_int, buffer: *mut c_void, length: usize) -> isize;
    fn write(fd: c_int, buffer: *const c_void, length: usize) -> isize;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn fork() -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn getpid() -> c_int;
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn event(events: u32, data: u64) -> [u8; 12] {
    let mut raw = [0u8; 12];
    raw[..4].copy_from_slice(&events.to_le_bytes());
    raw[4..].copy_from_slice(&data.to_le_bytes());
    raw
}

fn parts(raw: &[u8; 12]) -> (u32, u64) {
    (u32::from_le_bytes(raw[..4].try_into().unwrap()), u64::from_le_bytes(raw[4..].try_into().unwrap()))
}

pub fn run() {
    unsafe {
        const NONBLOCK: c_int = 0o4000;
        let mut number = 0u64;
        let eventfd_read = |fd: c_int, number: &mut u64| read(fd, (number as *mut u64).cast(), 8);

        // eventfd: a counter that reads empty with EAGAIN, adds up, and in semaphore mode counts down by one
        let counter = eventfd(0, NONBLOCK);
        let first = eventfd_read(counter, &mut number);
        println!("epoll: eventfd empty {first} errno {}", errno());
        for add in [3u64, 4] {
            write(counter, (&add as *const u64).cast(), 8);
        }
        let sum = eventfd_read(counter, &mut number);
        println!("epoll: eventfd read {sum} value {number}");
        let semaphore = eventfd(2, NONBLOCK | 1);
        let (one, two, three) = (
            eventfd_read(semaphore, &mut number),
            eventfd_read(semaphore, &mut number),
            eventfd_read(semaphore, &mut number),
        );
        println!("epoll: eventfd semaphore {one} {two} {three}");
        let small = read(counter, (&mut number as *mut u64).cast(), 4);
        println!("epoll: eventfd short read {small} errno {}", errno());
        println!("epoll: eventfd bad flags {} errno {}", eventfd(0, 0x10000), errno());

        // epoll on a pipe
        let mut ends = [0 as c_int; 2];
        pipe2(ends.as_mut_ptr(), NONBLOCK);
        let ep = epoll_create1(0);
        let mut ev = event(1, 77);
        println!("epoll: add pipe {}", epoll_ctl(ep, 1, ends[0], &mut ev));
        println!("epoll: add twice {} errno {}", epoll_ctl(ep, 1, ends[0], &mut ev), errno());
        let mut out = [[0u8; 12]; 4];
        println!("epoll: empty pipe {}", epoll_wait(ep, out.as_mut_ptr(), 4, 20));
        write(ends[1], b"abc".as_ptr().cast(), 3);
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 1000);
        println!("epoll: pipe with data {n} events {} data {}", parts(&out[0]).0, parts(&out[0]).1);
        let mut size = 0 as c_int;
        println!("epoll: FIONREAD {} bytes {size}", ioctl(ends[0], 0x541B, &mut size as *mut c_int));
        println!("epoll: FIONREAD bytes now {size}");
        let mut buffer = [0u8; 8];
        read(ends[0], buffer.as_mut_ptr().cast(), 8);
        let again = read(ends[0], buffer.as_mut_ptr().cast(), 8);
        println!("epoll: nonblocking pipe empty {again} errno {}", errno());
        println!("epoll: O_NONBLOCK in F_GETFL {}", fcntl(ends[0], 3) & NONBLOCK != 0);

        // an eventfd and the pipe in the same epoll; oneshot
        let mut ev = event(1 | (1 << 30), 5);
        println!("epoll: add eventfd {}", epoll_ctl(ep, 1, counter, &mut ev));
        let add = 1u64;
        write(counter, (&add as *const u64).cast(), 8);
        println!("epoll: eventfd ready {}", epoll_wait(ep, out.as_mut_ptr(), 4, 1000));
        println!("epoll: oneshot is off now {}", epoll_wait(ep, out.as_mut_ptr(), 4, 20));
        let mut ev = event(1, 6);
        println!("epoll: mod {}", epoll_ctl(ep, 3, counter, &mut ev));
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 1000);
        println!("epoll: after mod {n} data {}", parts(&out[0]).1);
        println!("epoll: del {}", epoll_ctl(ep, 2, counter, std::ptr::null_mut()));
        println!("epoll: del again {} errno {}", epoll_ctl(ep, 2, counter, std::ptr::null_mut()), errno());
        println!("epoll: mod missing {} errno {}", epoll_ctl(ep, 3, counter, &mut ev), errno());

        // peer closed: hangup is reported without asking
        close(ends[1]);
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 1000);
        println!("epoll: writer closed {n} hangup {}", parts(&out[0]).0 & 0x10 != 0);

        // errors
        let file = open(c"hello.txt".as_ptr(), 0);
        println!("epoll: regular file {} errno {}", epoll_ctl(ep, 1, file, &mut ev), errno());
        println!("epoll: bad descriptor {} errno {}", epoll_ctl(ep, 1, 99, &mut ev), errno());
        println!("epoll: not an epoll {} errno {}", epoll_ctl(file, 1, ends[0], &mut ev), errno());
        println!("epoll: itself {} errno {}", epoll_ctl(ep, 1, ep, &mut ev), errno());
        println!("epoll: bad pointer {} errno {}", epoll_ctl(ep, 1, ends[0], 8 as *mut [u8; 12]), errno());
        println!("epoll: no events asked {} errno {}", epoll_wait(ep, out.as_mut_ptr(), 0, 0), errno());
        println!("epoll: too many events {} errno {}", epoll_wait(ep, out.as_mut_ptr(), 100_000, 0), errno());
        println!("epoll: bad buffer {} errno {}", epoll_wait(ep, 8 as *mut [u8; 12], 4, 0), errno());
        println!("epoll: bad flags {} errno {}", epoll_create1(0x10000), errno());

        // timerfd: one shot after 50 ms, then every 20 ms
        let timer = timerfd_create(1, NONBLOCK);
        // far ahead for "not yet": a loaded machine may take longer between two calls than any short time
        let spec = [0i64, 0, 60, 0];
        println!("epoll: timerfd settime {}", timerfd_settime(timer, 0, &spec, std::ptr::null_mut()));
        let early = eventfd_read(timer, &mut number);
        println!("epoll: timer not yet {early} errno {}", errno());
        epoll_ctl(ep, 2, ends[0], std::ptr::null_mut());
        let soon = [0i64, 0, 0, 50_000_000];
        timerfd_settime(timer, 0, &soon, std::ptr::null_mut());
        let mut watch = event(1, 9);
        epoll_ctl(ep, 1, timer, &mut watch);
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 2000);
        println!("epoll: timer ready {}", n >= 1);
        let got = eventfd_read(timer, &mut number);
        println!("epoll: timer read {got} expirations {}", number);
        let mut left = [9i64; 4];
        println!("epoll: gettime of a spent timer {} {} {}", timerfd_gettime(timer, &mut left), left[2], left[3]);
        let every = [0i64, 20_000_000, 0, 20_000_000];
        let started = std::time::Instant::now();
        timerfd_settime(timer, 0, &every, std::ptr::null_mut());
        std::thread::sleep(std::time::Duration::from_millis(150));
        let got = eventfd_read(timer, &mut number);
        // the sleep may take much longer than asked: no more expirations than 20 ms periods that have passed
        let most = started.elapsed().as_millis() as u64 / 20 + 1;
        println!("epoll: interval timer read {got} counted several {}", number >= 3 && number <= most);
        timerfd_gettime(timer, &mut left);
        println!("epoll: interval kept {} {}", left[0], left[1]);
        let off = [0i64; 4];
        timerfd_settime(timer, 0, &off, std::ptr::null_mut());
        println!("epoll: disarmed {}", eventfd_read(timer, &mut number));
        let bad = [0i64, 0, 0, 2_000_000_000];
        println!("epoll: bad time {} errno {}", timerfd_settime(timer, 0, &bad, std::ptr::null_mut()), errno());
        println!("epoll: bad clock {} errno {}", timerfd_create(99, 0), errno());

        // a full pipe says EAGAIN instead of waiting
        let mut full = [0 as c_int; 2];
        pipe2(full.as_mut_ptr(), NONBLOCK);
        let chunk = [7u8; 4096];
        let mut total = 0;
        loop {
            let n = write(full[1], chunk.as_ptr().cast(), 4096);
            if n <= 0 {
                break;
            }
            total += n;
        }
        println!("epoll: full pipe took {total} then errno {}", errno());
        println!("epoll: bad pipe flags {} errno {}", pipe2(full.as_mut_ptr(), 0x10000), errno());

        // sendfile: a file into a pipe, with an offset that the caller keeps
        let mut channel = [0 as c_int; 2];
        pipe2(channel.as_mut_ptr(), 0);
        let source = open(c"hello.txt".as_ptr(), 0);
        let mut offset = 6i64;
        let sent = sendfile(channel[1], source, &mut offset, 100);
        println!("epoll: sendfile with offset sent {sent} offset now {offset}");
        let mut text = [0u8; 64];
        let n = read(channel[0], text.as_mut_ptr().cast(), 64);
        println!("epoll: sendfile text {:?}", String::from_utf8_lossy(&text[..n.max(0) as usize]));
        let sent = sendfile(channel[1], source, std::ptr::null_mut(), 5);
        println!("epoll: sendfile from the position {sent}");
        println!("epoll: sendfile bad offset {} errno {}", sendfile(channel[1], source, 8 as *mut i64, 5), errno());
        println!(
            "epoll: sendfile from a pipe {} errno {}",
            sendfile(channel[1], channel[0], std::ptr::null_mut(), 5),
            errno()
        );
        println!("epoll: sendfile bad descriptor {} errno {}", sendfile(99, source, std::ptr::null_mut(), 5), errno());

        // F_DUPFD with a minimum, dup3
        let high = fcntl(source, 0, 20);
        println!("epoll: F_DUPFD from 20 gives {}", high >= 20);
        println!("epoll: dup3 same descriptor {} errno {}", dup3(source, source, 0), errno());
        println!("epoll: dup3 to 30 {}", dup3(source, 30, 0));
        more();
    }
    println!("epoll: done");
}

unsafe extern "C" {
    fn close(fd: c_int) -> c_int;
}

/// signalfd, an epoll inherited by fork, the terminal in an epoll and edge triggering.
unsafe fn more() {
    const NONBLOCK: c_int = 0o4000;
    const EDGE: u32 = 1 << 31;
    unsafe {
        let ep = epoll_create1(0);
        let mut out = [[0u8; 12]; 4];

        // the terminal: ready for writing, not for reading while nothing was typed
        let added = epoll_ctl(ep, 1, 0, &mut event(1, 10));
        println!("epoll: add stdin {added} ready {}", epoll_wait(ep, out.as_mut_ptr(), 4, 0));
        epoll_ctl(ep, 1, 1, &mut event(4, 11));
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 0);
        println!("epoll: stdout ready {n} data {}", parts(&out[0]).1);
        epoll_ctl(ep, 2, 0, std::ptr::null_mut());
        epoll_ctl(ep, 2, 1, std::ptr::null_mut());

        // signalfd: a blocked signal is read as a record
        let mask = 1u64 << (10 - 1); // SIGUSR1
        syscall(14, 0i64, &mask as *const u64, 0i64, 8i64);
        let signals = syscall(289, -1i64, &mask as *const u64, 8i64, NONBLOCK as i64) as c_int;
        let mut record = [0u8; 128];
        let empty = read(signals, record.as_mut_ptr().cast(), 128);
        println!("epoll: signalfd empty {empty} errno {}", errno());
        epoll_ctl(ep, 1, signals, &mut event(1, 12));
        let before = epoll_wait(ep, out.as_mut_ptr(), 4, 0);
        syscall(62, getpid() as i64, 10i64);
        let after = epoll_wait(ep, out.as_mut_ptr(), 4, 1000);
        println!("epoll: signalfd in epoll {before} {after} data {}", parts(&out[0]).1);
        let got = read(signals, record.as_mut_ptr().cast(), 128);
        println!("epoll: signalfd read {got} signal {} then {}", record[0], epoll_wait(ep, out.as_mut_ptr(), 4, 0));
        let short = read(signals, record.as_mut_ptr().cast(), 64);
        println!("epoll: signalfd short read {short} errno {}", errno());
        let bad = syscall(289, -1i64, 8i64, 8i64, 0i64);
        println!("epoll: signalfd bad mask {bad} errno {}", errno());
        epoll_ctl(ep, 2, signals, std::ptr::null_mut());
        close(signals);

        // edge triggering: reported once, again when more arrives
        let mut ends = [0 as c_int; 2];
        pipe2(ends.as_mut_ptr(), NONBLOCK);
        epoll_ctl(ep, 1, ends[0], &mut event(1 | EDGE, 13));
        write(ends[1], b"a".as_ptr().cast(), 1);
        let first = epoll_wait(ep, out.as_mut_ptr(), 4, 0);
        let second = epoll_wait(ep, out.as_mut_ptr(), 4, 0);
        write(ends[1], b"b".as_ptr().cast(), 1);
        println!("epoll: edge {first} {second} {}", epoll_wait(ep, out.as_mut_ptr(), 4, 0));

        // a forked child waits on and changes the epoll of its parent
        epoll_ctl(ep, 3, ends[0], &mut event(1, 14));
        let child = fork();
        if child == 0 {
            let n = epoll_wait(ep, out.as_mut_ptr(), 4, 1000);
            println!("epoll: child waits {n} data {}", parts(&out[0]).1);
            println!("epoll: child changes {}", epoll_ctl(ep, 3, ends[0], &mut event(1, 15)));
            std::process::exit(0);
        }
        let mut status = 0;
        waitpid(child, &mut status, 0);
        let n = epoll_wait(ep, out.as_mut_ptr(), 4, 0);
        println!("epoll: parent after child {n} data {}", parts(&out[0]).1);

        // a closed descriptor whose copy is open stays watched
        let copy = dup3(ends[0], 40, 0);
        close(ends[0]);
        println!("epoll: through a copy {}", epoll_wait(ep, out.as_mut_ptr(), 4, 0));
        close(copy);
        println!("epoll: all closed {}", epoll_wait(ep, out.as_mut_ptr(), 4, 0));
        close(ends[1]);

        // closed descriptors leave nothing behind, also while a second epoll watches the same
        let other = epoll_create1(0);
        let mut added = 0;
        for _ in 0..300 {
            let mut ends = [0 as c_int; 2];
            pipe2(ends.as_mut_ptr(), 0);
            let first = epoll_ctl(ep, 1, ends[0], &mut event(1, 1));
            added += (first == 0 && epoll_ctl(other, 1, ends[0], &mut event(1, 2)) == 0) as u32;
            close(ends[0]);
            close(ends[1]);
        }
        println!("epoll: watched and closed {added}");
        close(other);
        close(ep);
    }
}
