//! `hello-std mm`: mprotect, munmap, mremap and mmap of a file. Runs the same on Linux and on DerpOS.

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

unsafe extern "C" {
    fn mmap(address: *mut c_void, length: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut u8;
    fn munmap(address: *mut u8, length: usize) -> c_int;
    fn mprotect(address: *mut u8, length: usize, prot: c_int) -> c_int;
    fn mremap(address: *mut u8, old: usize, new: usize, flags: c_int, ...) -> *mut u8;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
    fn pipe(ends: *mut c_int) -> c_int;
    fn read(fd: c_int, buffer: *mut u8, length: usize) -> isize;
    fn write(fd: c_int, buffer: *const u8, length: usize) -> isize;
}

const PAGE: usize = 4096;
const NONE: c_int = 0;
const R: c_int = 1;
const RW: c_int = 3;
const PRIVATE: c_int = 0x02;
const ANONYMOUS: c_int = 0x22;

fn fresh(pages: usize) -> *mut u8 {
    unsafe { mmap(std::ptr::null_mut(), pages * PAGE, RW, ANONYMOUS, -1, 0) }
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Runs `act` in a child: true if a fault ended it.
fn faults(act: impl FnOnce()) -> bool {
    unsafe {
        let child = fork();
        if child == 0 {
            act();
            _exit(0)
        }
        let mut status = 0;
        waitpid(child, &mut status, 0) == child && status != 0
    }
}

fn read_at(at: *mut u8) {
    unsafe { std::hint::black_box(at.read_volatile()) };
}

fn write_at(at: *mut u8) {
    unsafe { at.write_volatile(1) };
}

fn rights() {
    let page = fresh(1);
    unsafe {
        write_at(page);
        let read_only = mprotect(page, PAGE, R) == 0;
        let kept = page.read_volatile() == 1;
        let write_stops = faults(|| write_at(page));
        let none = mprotect(page, PAGE, NONE) == 0;
        let read_stops = faults(|| read_at(page));
        let again = mprotect(page, PAGE, RW) == 0 && page.read_volatile() == 1;
        write_at(page);
        println!("mm: read only {read_only} {kept} {write_stops}, no rights {none} {read_stops}, back {again}");
        // code cannot run from a writable page that was not made executable
        page.write_volatile(0xC3);
        let run: extern "C" fn() = std::mem::transmute(page);
        println!("mm: data does not run {}", faults(|| run()));
        munmap(page, PAGE);
    }
}

fn releasing() {
    let block = fresh(3);
    unsafe {
        (0..3).for_each(|i| block.add(i * PAGE).write_volatile(i as u8 + 1));
        let gone = munmap(block.add(PAGE), PAGE) == 0;
        let stops = faults(|| read_at(block.add(PAGE)));
        let around = block.read_volatile() == 1 && block.add(2 * PAGE).read_volatile() == 3;
        let protect = mprotect(block, 3 * PAGE, R);
        println!("mm: munmap {gone} {stops} {around}, mprotect over the hole {protect} errno {}", errno());
        munmap(block, 3 * PAGE);
    }
    // more in total than a program may hold, and than its address window is large
    let mut zeroed = true;
    for round in 0..1500 {
        let block = fresh(256);
        if block as isize == -1 {
            println!("mm: churn failed in round {round}");
            return;
        }
        unsafe {
            zeroed &= block.read_volatile() == 0 && block.add(255 * PAGE).read_volatile() == 0;
            block.write_volatile(7);
            block.add(255 * PAGE).write_volatile(7);
            munmap(block, 256 * PAGE);
        }
    }
    println!("mm: 1500 MiB taken and given back, zeroed {zeroed}");
}

fn moving() {
    let block = fresh(2);
    unsafe {
        (0..2 * PAGE).for_each(|i| block.add(i).write_volatile((i % 251) as u8));
        let bigger = mremap(block, 2 * PAGE, 64 * PAGE, 1);
        let kept = (0..2 * PAGE).all(|i| bigger.add(i).read_volatile() == (i % 251) as u8);
        bigger.add(63 * PAGE).write_volatile(9);
        let old_gone = bigger == block || faults(|| read_at(block));
        let smaller = mremap(bigger, 64 * PAGE, PAGE, 0);
        let tail_gone = smaller == bigger && faults(|| read_at(bigger.add(PAGE)));
        println!("mm: mremap kept {kept}, old gone {old_gone}, shrunk {tail_gone}");
        munmap(smaller, PAGE);
    }
}

/// Another thread writes all the time while the right is taken away: its CPU must forget the old one.
fn other_cpu() {
    let page = fresh(1) as usize;
    let stopped = faults(move || {
        static RUNNING: AtomicU8 = AtomicU8::new(0);
        std::thread::spawn(move || {
            loop {
                write_at(page as *mut u8);
                RUNNING.store(1, Ordering::SeqCst);
            }
        });
        while RUNNING.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        unsafe { mprotect(page as *mut u8, PAGE, R) };
        std::thread::sleep(Duration::from_secs(1));
    });
    println!("mm: a writing thread is stopped {stopped}");
}

/// A read sleeps with its buffer checked; then the buffer is taken away. The system has to survive the late write.
fn late_write(take: impl Fn(*mut u8)) -> isize {
    let page = fresh(1) as usize;
    let mut ends = [0; 2];
    unsafe { pipe(ends.as_mut_ptr()) };
    let reader = std::thread::spawn(move || unsafe { read(ends[0], page as *mut u8, 4) });
    std::thread::sleep(Duration::from_millis(300));
    take(page as *mut u8);
    unsafe { write(ends[1], b"late".as_ptr(), 4) };
    reader.join().unwrap_or(-2)
}

fn file() {
    use std::os::fd::AsRawFd;
    let Ok(file) = std::fs::File::open("hello.txt") else { return println!("mm: no hello.txt") };
    unsafe {
        let at = mmap(std::ptr::null_mut(), 2 * PAGE, R, PRIVATE, file.as_raw_fd(), 0);
        let text = std::slice::from_raw_parts(at, 5);
        println!("mm: file {:?}, zero behind {}", String::from_utf8_lossy(text), at.add(PAGE).read_volatile() == 0);
        println!("mm: file mapping is read only {}", faults(|| write_at(at)));
        munmap(at, 2 * PAGE);
    }
}

pub fn run() {
    rights();
    releasing();
    moving();
    file();
    other_cpu();
    let read_only = late_write(|page| unsafe {
        mprotect(page, PAGE, R);
    });
    let unmapped = late_write(|page| unsafe {
        munmap(page, PAGE);
    });
    println!("mm: late writes {read_only} {unmapped}");
    println!("mm: done");
}
