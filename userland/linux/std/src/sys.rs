//! `hello-std sys`: the system calls that came with issue #14. Runs the same on Linux and on DerpOS.

use std::ffi::{c_char, c_int, c_long, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn sigaltstack(new: *const [usize; 3], old: *mut [usize; 3]) -> c_int;
    fn sigaction(signal: c_int, new: *const Action, old: *mut Action) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn getpid() -> c_int;
    fn getpgrp() -> c_int;
    fn getsid(pid: c_int) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
    fn readlink(path: *const c_char, buffer: *mut c_char, size: usize) -> isize;
    fn pwrite(fd: c_int, buffer: *const c_void, length: usize, offset: i64) -> isize;
    fn mmap(address: *mut c_void, length: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn mremap(address: *mut c_void, old: usize, new: usize, flags: c_int, ...) -> *mut c_void;
    fn times(buffer: *mut [c_long; 4]) -> c_long;
    fn clock_getres(clock: c_int, out: *mut [i64; 2]) -> c_int;
    fn getrlimit(resource: c_int, out: *mut [u64; 2]) -> c_int;
    fn getrusage(who: c_int, out: *mut [u64; 18]) -> c_int;
}

/// musl's `struct sigaction`.
#[repr(C)]
struct Action {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}

static STACK: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);
static ON_ALT: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_signal(_: c_int) {
    let local = 0u8;
    let at = &local as *const u8 as usize;
    let (start, size) = (STACK.load(Ordering::SeqCst), SIZE.load(Ordering::SeqCst));
    ON_ALT.store((at >= start && at < start + size) as usize + 1, Ordering::SeqCst);
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub fn run() {
    unsafe {
        // sigaltstack: a handler marked SA_ONSTACK runs on the stack given
        let memory = Box::leak(vec![0u8; 32768].into_boxed_slice());
        STACK.store(memory.as_ptr() as usize, Ordering::SeqCst);
        SIZE.store(memory.len(), Ordering::SeqCst);
        let new = [memory.as_ptr() as usize, 0, memory.len()];
        let mut old = [0usize; 3];
        let small = [memory.as_ptr() as usize, 0, 100];
        let refused = sigaltstack(&small, std::ptr::null_mut());
        println!("sys: small signal stack refused {} errno {}", refused, errno());
        sigaltstack(&new, std::ptr::null_mut());
        sigaltstack(std::ptr::null(), &mut old);
        println!("sys: sigaltstack kept {}", old[0] == new[0] && old[2] == new[2] && old[1] == 0);
        let mut action: Action = std::mem::zeroed();
        (action.handler, action.flags) = (on_signal as extern "C" fn(c_int) as usize, 0x0800_0000);
        sigaction(10, &action, std::ptr::null_mut());
        kill(getpid(), 10);
        println!("sys: handler on the signal stack {}", ON_ALT.load(Ordering::SeqCst) == 2);
        action.flags = 0;
        sigaction(12, &action, std::ptr::null_mut());
        ON_ALT.store(0, Ordering::SeqCst);
        kill(getpid(), 12);
        println!("sys: handler without SA_ONSTACK stays on the stack {}", ON_ALT.load(Ordering::SeqCst) == 1);

        let mut limit = [0u64; 2];
        let ok = getrlimit(3, &mut limit);
        let soft = limit[0];
        println!("sys: stack limit {} {} bad resource {}", ok, soft, getrlimit(99, &mut limit));
        let mut limit = [0u64; 2];
        let ok = syscall(302, 0, 7, 0usize, &mut limit as *mut [u64; 2]);
        println!("sys: prlimit nofile {} {}", ok, limit[0] > 0);
        println!("sys: prlimit of another process {}", syscall(302, 4242, 7, 0usize, 0usize));

        let name = b"derp-prog\0";
        prctl(15, name.as_ptr());
        let mut back = [0u8; 16];
        prctl(16, back.as_mut_ptr());
        println!("sys: prctl name {:?}", String::from_utf8_lossy(&back[..9]));
        println!("sys: prctl unknown option {}", prctl(9999));

        println!("sys: process group is own {} session is own {}", getpgrp() == getpid(), getsid(0) == getpid());
        let mut usage = [1u64; 18];
        println!("sys: getrusage {} first word {}", getrusage(0, &mut usage), usage[0]);
        let mut tms = [0 as c_long; 4];
        println!("sys: times counts {}", times(&mut tms) > 0);
        let mut res = [0i64; 2];
        let good = clock_getres(1, &mut res);
        let nanos = res[1];
        println!("sys: clock_getres {} {} bad clock {}", good, nanos, clock_getres(99, &mut res));

        let mut buffer = [0 as c_char; 64];
        let (a, b) = (readlink(c"hello.txt".as_ptr(), buffer.as_mut_ptr(), 64), errno());
        let (c, d) = (readlink(c"nothing.txt".as_ptr(), buffer.as_mut_ptr(), 64), errno());
        println!("sys: readlink of a file {a} errno {b}, of a missing file {c} errno {d}");
        println!(
            "sys: faccessat2 {} then {} errno {}",
            syscall(439, -100, c"hello.txt".as_ptr(), 0, 0),
            syscall(439, -100, c"nothing.txt".as_ptr(), 0, 0),
            errno()
        );

        let page = mmap(std::ptr::null_mut(), 4096, 3, 0x22, -1, 0) as *mut u8;
        for i in 0..4096 {
            *page.add(i) = (i % 251) as u8;
        }
        let bigger = mremap(page.cast(), 4096, 3 * 4096, 1) as *mut u8;
        let kept = (0..4096).all(|i| *bigger.add(i) == (i % 251) as u8);
        *bigger.add(3 * 4096 - 1) = 7;
        println!("sys: mremap grew and kept the contents {}", kept && *bigger.add(3 * 4096 - 1) == 7);
        let bad = mremap(page.add(1).cast(), 4096, 8192, 1) as isize;
        println!("sys: mremap with a bad address {} errno {}", bad, errno());
    }
    // pwrite leaves the file position alone (the volume is writable in this test)
    {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let mut file = std::fs::File::create("sys.tmp").unwrap();
        file.write_all(b"aaaa").unwrap();
        let n = unsafe { pwrite(file.as_raw_fd(), b"ZZ".as_ptr().cast(), 2, 2) };
        file.write_all(b"b").unwrap();
        drop(file);
        let mut text = String::new();
        std::fs::File::open("sys.tmp").unwrap().read_to_string(&mut text).unwrap();
        println!("sys: pwrite wrote {n}, file is {text:?}");
        let to_stdin = unsafe { pwrite(0, b"x".as_ptr().cast(), 1, 0) };
        println!("sys: pwrite on the terminal {to_stdin} errno {}", errno());
        let _ = std::fs::remove_file("sys.tmp");
    }
    println!("sys: done");
}
