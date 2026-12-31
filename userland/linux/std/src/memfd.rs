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
