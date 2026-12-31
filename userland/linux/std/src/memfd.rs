//! `hello-std memfd`: a file in memory (`memfd_create`) with shared mappings and seals, and a futex requeue, as
//! Mesa's software renderer and musl's condition variables use them. The same calls work on Linux.

use std::sync::atomic::{AtomicU32, Ordering};

unsafe extern "C" {
    fn syscall(number: i64, ...) -> i64;
    fn __errno_location() -> *mut i32;
}

const READ: i64 = 0;
const WRITE: i64 = 1;
const CLOSE: i64 = 3;
const LSEEK: i64 = 8;
const MMAP: i64 = 9;
const MUNMAP: i64 = 11;
const FSTAT: i64 = 5;
const FORK: i64 = 57;
const WAIT4: i64 = 61;
const EXIT_GROUP: i64 = 231;
const FCNTL: i64 = 72;
const FTRUNCATE: i64 = 77;
const FUTEX: i64 = 202;
const FALLOCATE: i64 = 285;
const MEMFD_CREATE: i64 = 319;
const ADD_SEALS: i64 = 1033;
const GET_SEALS: i64 = 1034;
const SHARED: i64 = 1;
const PRIVATE: i64 = 2;

fn errno() -> i32 {
    // SAFETY: the calling thread's errno
    unsafe { *__errno_location() }
}

fn call(number: i64, a: i64, b: i64, c: i64) -> i64 {
    // SAFETY: the arguments below are what each call expects
    unsafe { syscall(number, a, b, c) }
}

fn map(fd: i64, length: i64, flags: i64, offset: i64) -> Option<*mut u8> {
    // SAFETY: a new mapping the kernel places
    let at = unsafe { syscall(MMAP, 0i64, length, 3i64, flags, fd, offset) };
    (at != -1).then_some(at as *mut u8)
}

pub fn run() {
    // SAFETY: a NUL ended name
    let fd = unsafe { syscall(MEMFD_CREATE, c"test".as_ptr(), 2i64) };
    if fd < 0 {
        println!("memfd: not created, error {}", errno());
        return;
    }
    call(FTRUNCATE, fd, 8192, 0);
    let (Some(first), Some(second)) = (map(fd, 8192, SHARED, 0), map(fd, 4096, SHARED, 4096)) else {
        println!("memfd: no mapping, error {}", errno());
        return;
    };
    // SAFETY: both mappings are as long as used here
    unsafe {
        first.add(4096).write_volatile(17);
        println!("memfd: mappings share {}", second.read_volatile() == 17);
    }
    // the file grows while mapped; write and read go to the same memory
    call(LSEEK, fd, 8192, 0);
    let written = call(WRITE, fd, b"abc".as_ptr() as i64, 3);
    let mut back = [0u8; 3];
    call(LSEEK, fd, 8192, 0);
    let read = call(READ, fd, back.as_mut_ptr() as i64, 3);
    println!("memfd: grown by write {}", written == 3 && read == 3 && &back == b"abc" && call(LSEEK, fd, 0, 2) == 8195);
    let private = map(fd, 8192, PRIVATE, 0).map(|p| {
        // SAFETY: a private mapping of 8192 bytes
        unsafe {
            let copied = p.add(4096).read_volatile() == 17;
            p.add(4096).write_volatile(99);
            call(MUNMAP, p as i64, 8192, 0);
            copied && second.read_volatile() == 17
        }
    });
    println!("memfd: private mapping is a copy {}", private == Some(true));
    // SAFETY: fallocate takes four arguments
    let punched = unsafe { syscall(FALLOCATE, fd, 3i64, 4096i64, 4096i64) };
    // SAFETY: as above
    println!("memfd: hole reads zero {}", punched == 0 && unsafe { second.read_volatile() } == 0);
    let sealed = call(FCNTL, fd, ADD_SEALS, 2);
    let refused = call(FTRUNCATE, fd, 100, 0) == -1 && errno() == 1;
    let busy = call(FCNTL, fd, ADD_SEALS, 8) == -1 && errno() == 16;
    println!("memfd: seals {sealed} {} {refused} {busy}", call(FCNTL, fd, GET_SEALS, 0));
    call(CLOSE, fd, 0, 0);
    // SAFETY: the mappings keep the memory after the file is closed
    unsafe {
        first.write_volatile(5);
        println!("memfd: mapping outlives the file {}", first.read_volatile() == 5);
    }
    call(MUNMAP, first as i64, 8192, 0);
    call(MUNMAP, second as i64, 4096, 0);
    requeue();
    other();
    forked();
    stale();
}

fn create(name: &[u8]) -> i64 {
    // SAFETY: a NUL ended name
    unsafe { syscall(MEMFD_CREATE, name.as_ptr(), 0i64) }
}

/// Inode numbers, a private mapping of a part, a write of nothing, a name that is too long.
fn other() {
    let (one, two) = (create(b"one\0"), create(b"two\0"));
    let inode = |fd: i64| {
        let mut stat = [0u64; 18];
        call(FSTAT, fd, stat.as_mut_ptr() as i64, 0);
        stat[1]
    };
    println!("memfd: inodes are numbers {}", inode(one) != inode(two) && inode(one) < 1 << 48 && inode(one) != 0);
    call(FTRUNCATE, one, 3 * 4096, 0);
    call(LSEEK, one, 2 * 4096, 0);
    call(WRITE, one, b"z".as_ptr() as i64, 1);
    let part = map(one, 4096, PRIVATE, 2 * 4096);
    // SAFETY: a mapping of one page
    println!("memfd: private part at an offset {}", part.is_some_and(|p| unsafe { p.read_volatile() } == b'z'));
    call(LSEEK, one, 100_000, 0);
    let nothing = call(WRITE, one, b"z".as_ptr() as i64, 0);
    println!("memfd: write of nothing {nothing}, size {}", call(LSEEK, one, 0, 2));
    let mut long = [b'n'; 300];
    long[299] = 0;
    println!("memfd: long name refused {}", create(&long) == -1 && errno() == 22);
    call(CLOSE, one, 0, 0);
    call(CLOSE, two, 0, 0);
}

/// A thread still waits at a shared futex whose memory is unmapped and closed: new memory is not that futex, so a
/// wake there finds nobody.
fn stale() {
    let shared_page = || {
        let fd = create(b"stale\0");
        call(FTRUNCATE, fd, 4096, 0);
        let page = map(fd, 4096, SHARED, 0);
        call(CLOSE, fd, 0, 0);
        page.map(|p| p as i64)
    };
    let Some(old) = shared_page() else { return println!("memfd: no shared page") };
    let waiter = std::thread::spawn(move || {
        let limit = [1i64, 0];
        // SAFETY: the word is mapped when the wait starts; waits while it is 0, at most a second
        unsafe { syscall(FUTEX, old, 0i64, 0i64, limit.as_ptr()) }
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    call(MUNMAP, old, 4096, 0);
    let Some(new) = shared_page() else { return println!("memfd: no second page") };
    let woken = call(FUTEX, new, 1, 1);
    let timed_out = waiter.join().unwrap_or(0) == -1;
    println!("memfd: a stale waiter takes no wake {}", woken == 0 && timed_out);
    call(MUNMAP, new, 4096, 0);
}

/// A futex without FUTEX_PRIVATE_FLAG in a memfd joins a program and its fork.
fn forked() {
    let fd = create(b"shared\0");
    call(FTRUNCATE, fd, 4096, 0);
    let Some(word) = map(fd, 4096, SHARED, 0) else { return println!("memfd: no shared page") };
    let word = word as i64;
    let child = call(FORK, 0, 0, 0);
    if child == 0 {
        let limit = [5i64, 0];
        // SAFETY: the word is mapped; waits while it is 0, at most 5 seconds
        let woken = unsafe { syscall(FUTEX, word, 0i64, 0i64, limit.as_ptr()) };
        call(EXIT_GROUP, i64::from(woken != 0), 0, 0);
    }
    let mut woken = 0;
    for _ in 0..500 {
        woken = call(FUTEX, word, 1, 1);
        if woken != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut status = -1i32;
    // SAFETY: wait4 writes the status
    unsafe { syscall(WAIT4, child, &mut status as *mut i32, 0i64, 0i64) };
    println!("memfd: futex across fork woken {woken}, child status {status}");
}

/// A thread waits on one word, is moved to a second one and woken there.
fn requeue() {
    static FIRST: AtomicU32 = AtomicU32::new(1);
    static SECOND: AtomicU32 = AtomicU32::new(1);
    let futex = |word: &AtomicU32, op: i64, value: i64, count: i64, target: &AtomicU32, compare: i64| {
        // SAFETY: two live words, and the numbers the operation takes
        unsafe { syscall(FUTEX, word.as_ptr(), op, value, count, target.as_ptr(), compare) }
    };
    let waiter = std::thread::spawn(move || {
        // SAFETY: waits while the word is 1, at most 5 seconds
        let limit = [5i64, 0];
        unsafe { syscall(FUTEX, FIRST.as_ptr(), 128i64, 1i64, limit.as_ptr()) }
    });
    let mut moved = 0;
    for _ in 0..500 {
        moved = futex(&FIRST, 128 + 4, 0, 1, &SECOND, 1);
        if moved != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let wrong = futex(&FIRST, 128 + 4, 0, 1, &SECOND, 7) == -1 && errno() == 11;
    FIRST.store(0, Ordering::Release);
    let woken = futex(&SECOND, 128 + 1, 1, 0, &SECOND, 0);
    let result = waiter.join().unwrap_or(-1);
    println!("memfd: requeue moved {moved}, wrong value refused {wrong}, woken {woken}, waiter {result}");
}
