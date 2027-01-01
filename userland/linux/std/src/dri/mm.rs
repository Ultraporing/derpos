//! `hello-std dri mm`: what GPU drivers need of a program's memory (DerpOS only, after `display selftest`, which turns
//! the drivers' test calls on, kernel/lx/gpu/mm_test.c). A mapped buffer that the driver takes back and faults in
//! again, userptr's notifier with `hmm_range_fault`, and a worker that writes into the program (`kthread_use_mm`).

use super::abi::*;
use super::card;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

unsafe extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn mprotect(address: isize, length: usize, protection: i32) -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn _exit(code: i32) -> !;
}

const PAGE: usize = 4096;
const RW: i32 = PROT_READ | PROT_WRITE;
const MAP_ANONYMOUS: i32 = 0x20;
const EPERM: i64 = 1;
const ENOENT: i64 = 2;

const WATCH: u32 = 1;
const FAULT: u32 = 2;
const STATUS: u32 = 3;
const WRITE: u32 = 4;
const EVICT: u32 = 5;

/// `struct lx_mm_test`.
#[repr(C)]
#[derive(Default)]
struct Call {
    op: u32,
    arg: u32,
    address: u64,
    length: u64,
    result: i64,
    count: u64,
    told: u64,
    first: u64,
    retry: u32,
    pad: u32,
}

const TEST: u64 = ((3u32 << 30) | ((size_of::<Call>() as u32) << 16) | ((b'D' as u32) << 8) | 1) as u64;

/// The answer to one test call; a `result` of `i64::MIN` if the ioctl itself failed.
fn call(card: i32, op: u32, arg: u32, address: isize, length: usize, count: u64) -> Call {
    let mut call = Call { op, arg, address: address as u64, length: length as u64, count, ..Call::default() };
    if ioctl(card, TEST, &mut call) != 0 {
        call.result = i64::MIN;
    }
    call
}

fn anonymous(at: isize, length: usize) -> isize {
    let fixed = if at != 0 { MAP_FIXED } else { 0 };
    mmap(at as usize, length, RW, MAP_PRIVATE | MAP_ANONYMOUS | fixed, -1, 0)
}

fn load(at: isize) -> u64 {
    // SAFETY: the test reads memory it has mapped
    unsafe { (at as *const u64).read_volatile() }
}

fn store(at: isize, value: u64) {
    // SAFETY: the test writes memory it has mapped
    unsafe { (at as *mut u64).write_volatile(value) }
}

/// Runs `work` in a child; true if it returned true. `None`: a signal ended it.
fn in_child(work: impl FnOnce() -> bool) -> Option<bool> {
    // SAFETY: the child only runs `work` and ends
    let child = unsafe { fork() };
    if child == 0 {
        let good = work();
        // SAFETY: ends the child
        unsafe { _exit(if good { 0 } else { 1 }) }
    }
    let mut status = 0;
    // SAFETY: waits for the child just made
    unsafe { waitpid(child, &mut status, 0) };
    (child > 0 && status & 0x7F == 0).then_some(status >> 8 == 0)
}

pub fn run() {
    let Some(card) = open(CARD, O_RDWR) else {
        println!("dri: mm needs the card, error {}", errno());
        return;
    };
    if call(card, STATUS, 0, 0, 0, 0).result == i64::MIN {
        println!("dri: mm needs `display selftest` first, error {}", errno());
        return;
    }
    let Some(buffer) = card::buffer(card, 64, 64) else {
        println!("dri: mm: no buffer, error {}", errno());
        return;
    };
    let (handle, size) = (buffer.dumb.handle, buffer.dumb.size as usize);
    let mut map = MapDumb { handle, ..Default::default() };
    ioctl(card, MAP_DUMB, &mut map);
    let at = mmap(0, size, RW, MAP_SHARED, card, map.offset);
    if at <= 0 {
        println!("dri: mm: no mapping, error {}", errno());
        return;
    }
    let evict = || call(card, EVICT, handle, 0, 0, 0).result == 0;
    taken_back(at, size, &evict);
    under_a_thread(at, &evict);
    user_pointer(card, at);
    worker(card, at, &evict);
    let gone = munmap(at, size) == 0 && evict();
    println!("dri: mm eviction of an unmapped buffer {gone}");
    close(card);
}

/// The pages come back with what they had: for the program, the kernel, a child, and after mprotect and munmap.
fn taken_back(at: isize, size: usize, evict: &impl Fn() -> bool) {
    let second = at + PAGE as isize;
    store(at, 1);
    store(second, 2);
    let mut good = evict() && load(at) == 1 && load(second) == 2;
    store(at, 3);
    good &= evict() && load(at) == 3;
    println!("dri: mm taken back and faulted in {good}");
    let mut ends = [0i32; 2];
    let mut seen = 0u64;
    // SAFETY: a new pipe, and a write from memory of the test
    let piped = unsafe { pipe(ends.as_mut_ptr()) == 0 && evict() && syscall(1, ends[1], at as *const u8, 8usize) == 8 };
    let good = piped && read(ends[0], (&mut seen as *mut u64).cast(), 8) == 8 && seen == 3;
    println!("dri: mm the kernel reads an evicted page {good}");
    let shared = evict()
        && in_child(|| {
            let good = load(at) == 3 && evict() && load(at) == 3;
            store(at, 4);
            good
        }) == Some(true);
    println!("dri: mm a child faults it in too {}", shared && load(at) == 4);
    // SAFETY: rights of the test's own mapping
    let closed = unsafe { mprotect(at, PAGE, PROT_READ) } == 0 && evict();
    let refused = in_child(|| {
        store(at, 9);
        true
    });
    // SAFETY: as above
    let reopened = load(at) == 4 && unsafe { mprotect(at, PAGE, RW) } == 0 && evict();
    store(at, 5);
    println!("dri: mm rights survive eviction {}", closed && refused.is_none() && reopened && load(at) == 5);
    let cut = evict() && munmap(at, PAGE) == 0 && evict() && load(second) == 2;
    let fresh = anonymous(at, PAGE) == at && load(at) == 0 && evict() && load(at) == 0;
    println!("dri: mm a page given up stays given up {}", cut && fresh && size > PAGE);
}

/// A thread works on the buffer while it is taken away again and again.
fn under_a_thread(at: isize, evict: &impl Fn() -> bool) {
    let page = at + PAGE as isize;
    let stop = Arc::new(AtomicBool::new(false));
    let seen = stop.clone();
    let worker = std::thread::spawn(move || {
        let mut value = 0;
        while !seen.load(Ordering::Acquire) {
            value += 1;
            store(page, value);
            if load(page) != value {
                return false;
            }
        }
        true
    });
    let evicted = (0..200).all(|_| evict());
    stop.store(true, Ordering::Release);
    println!("dri: mm evicted under a running thread {}", evicted && worker.join().unwrap_or(false));
}

/// A range followed by a notifier and walked by `hmm_range_fault`, as userptr does it.
fn user_pointer(card: i32, buffer: isize) {
    const PAGES: usize = 8;
    let at = anonymous(0, PAGES * PAGE);
    store(at, 0x1234);
    let watched = call(card, WATCH, 0, at, PAGES * PAGE, 0).result == 0;
    let found = call(card, FAULT, 1, 0, 0, 0);
    let good = watched && found.result == 0 && found.count == PAGES as u64 && found.first == 0x1234;
    println!("dri: mm hmm finds the pages {}", good && found.retry == 0 && found.told == 0);
    // SAFETY: rights of the test's own mapping
    unsafe { mprotect(at, PAGE, PROT_READ) };
    let after = call(card, STATUS, 0, 0, 0, 0);
    let write = call(card, FAULT, 1, 0, 0, 0).result;
    let read = call(card, FAULT, 0, 0, 0, 0).result;
    println!("dri: mm mprotect is told {}", after.told >= 1 && after.retry == 1 && write == -EPERM && read == 0);
    let half = at + (PAGES / 2 * PAGE) as isize;
    let told = call(card, STATUS, 0, 0, 0, 0).told;
    munmap(half, PAGES / 2 * PAGE);
    let gone = call(card, FAULT, 0, 0, 0, 0);
    println!("dri: mm munmap is told {}", gone.told > told && gone.result == -(EFAULT as i64));
    let told = gone.told;
    let back = anonymous(half, PAGES / 2 * PAGE) == half;
    let found = call(card, FAULT, 0, 0, 0, 0);
    println!("dri: mm mapped anew {}", back && found.told > told && found.count == PAGES as u64);
    // another process's memory is not this one's, and its end is told
    let child = in_child(|| {
        let own = call(card, FAULT, 0, 0, 0, 0).result == -ENOENT;
        own && call(card, WATCH, 0, at, PAGE, 0).result == 0 && call(card, FAULT, 0, 0, 0, 0).result == 0
    });
    let ended = call(card, STATUS, 0, 0, 0, 0);
    println!("dri: mm the end of a program is told {}", child == Some(true) && ended.told >= 1);
    let refused = [(at + 1, PAGE), (at, 0), (at, usize::MAX & !(PAGE - 1)), (at, 1 << 40)]
        .iter()
        .all(|&(from, length)| call(card, WATCH, 0, from, length, 0).result == -(EINVAL as i64));
    let nowhere = [0x1000isize, isize::MIN, -(2 * PAGE as isize)].iter().all(|&from| {
        let watched = call(card, WATCH, 0, from, PAGE, 0).result;
        watched != 0 || call(card, FAULT, 0, 0, 0, 0).result == -(EFAULT as i64)
    });
    // driver memory has no pages to hand out
    let device = call(card, WATCH, 0, buffer + PAGE as isize, PAGE, 0).result == 0
        && call(card, FAULT, 0, 0, 0, 0).result == -(EFAULT as i64);
    println!("dri: mm hostile ranges {}", refused && nowhere && device);
    munmap(at, PAGES * PAGE);
}

/// A kernel thread writes into the program, as xe writes a user fence.
fn worker(card: i32, buffer: isize, evict: &impl Fn() -> bool) {
    let at = anonymous(0, PAGE);
    let now = call(card, WRITE, 0, at, 8, 77).result == 0 && load(at) == 77;
    let page = buffer + PAGE as isize;
    let device = evict() && call(card, WRITE, 0, page, 8, 78).result == 0 && load(page) == 78;
    println!("dri: mm a worker writes into the program {}", now && device);
    // SAFETY: rights of the test's own mapping
    unsafe { mprotect(at, PAGE, PROT_READ) };
    let read_only = call(card, WRITE, 0, at, 8, 1).result == -(EFAULT as i64) && load(at) == 77;
    munmap(at, PAGE);
    let unmapped = call(card, WRITE, 0, at, 8, 1).result == -(EFAULT as i64);
    println!("dri: mm a worker keeps to the program's rights {}", read_only && unmapped);
    let left = in_child(|| {
        let own = anonymous(0, PAGE);
        call(card, WRITE, 300, own, 8, 1).result == 0
    });
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let status = call(card, STATUS, 0, 0, 0, 0).result;
    println!("dri: mm a worker after the program ended {}", left == Some(true) && status == -(EFAULT as i64));
}
