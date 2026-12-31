//! Arguments no driver should get: bad pointers, huge numbers, other clients' buffers, waits that never end. Every
//! line has to say true, and the system has to go on.

use super::abi::*;
use super::card;
use std::ffi::c_void;
use std::sync::atomic::Ordering::Relaxed;

unsafe extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    fn siginterrupt(signal: i32, interrupt: i32) -> i32;
    fn _exit(code: i32) -> !;
}

/// Addresses that are no memory of the program: null page, unmapped, the kernel's half.
const BAD: [u64; 4] = [8, 0x7F80_7000_0000, 0xFFFF_8000_0000_0000, u64::MAX - 8];

fn failed_with(result: i32, error: i32) -> bool {
    result == -1 && errno() == error
}

fn sleep(milliseconds: u64) {
    std::thread::sleep(std::time::Duration::from_millis(milliseconds));
}

extern "C" fn nothing(_: i32) {}

pub fn run() {
    let Some(render) = open(RENDER, O_RDWR) else {
        println!("dri: no render node, error {}", errno());
        return;
    };
    pointers(render);
    buffers(render);
    descriptors(render);
    exhaust();
    waits(render);
    threads();
    // many opens and closes, buffers never destroyed: the files' release frees them
    let mut ok = true;
    for _ in 0..100 {
        let Some(fd) = open(RENDER, O_RDWR) else {
            ok = false;
            break;
        };
        let mut dumb = Dumb { width: 1024, height: 1024, bpp: 32, ..Default::default() };
        // a render node has no dumb buffers; syncobjs stand in for objects
        let refused = failed_with(ioctl(fd, CREATE_DUMB, &mut dumb), EACCES);
        let mut object = [0u32; 2];
        ok &= refused && ioctl(fd, SYNCOBJ_CREATE, object.as_mut_ptr()) == 0;
        close(fd);
    }
    println!("dri: hostile opens and closes {ok}");
    close(render);
    println!("dri: hostile done");
}

fn pointers(fd: i32) {
    let all = BAD.iter().all(|&at| {
        failed_with(ioctl(fd, VERSION, at as *mut u8), EFAULT)
            && failed_with(ioctl(fd, SYNCOBJ_CREATE, at as *mut u8), EFAULT)
    });
    println!("dri: hostile argument pointers {all}");
    // pointers inside a structure
    let nested = BAD.iter().all(|&at| {
        let mut version = Version { name_len: 64, name: at as *mut u8, ..Default::default() };
        let mut wait = SyncobjWait { handles: at, count: 4, ..Default::default() };
        failed_with(ioctl(fd, VERSION, &mut version), EFAULT) && failed_with(ioctl(fd, SYNCOBJ_WAIT, &mut wait), EFAULT)
    });
    println!("dri: hostile nested pointers {nested}");
    let mut wait = SyncobjWait { handles: 8, count: u32::MAX, ..Default::default() };
    let huge = ioctl(fd, SYNCOBJ_WAIT, &mut wait) == -1;
    let mut byte = 0u8;
    let unknown = ioctl(fd, 0xC008_64FF, &mut byte) == -1
        && failed_with(ioctl(fd, 0x1234_5678, &mut byte), ENOTTY)
        // the largest size a number can name
        && ioctl(fd, (3 << 30) | (0x3FFF << 16) | (0x64 << 8) | 0xBF, 8 as *mut u8) == -1;
    println!("dri: hostile counts and numbers {}", huge && unknown);
}

fn buffers(render: i32) {
    let card = open(CARD, O_RDWR);
    let Some(card) = card else {
        println!("dri: hostile buffers need the card, error {}", errno());
        return;
    };
    let mut huge = Dumb { width: 1 << 20, height: 1 << 20, bpp: 32, ..Default::default() };
    let mut wrap = Dumb { width: u32::MAX, height: u32::MAX, bpp: u32::MAX, ..Default::default() };
    let sizes = ioctl(card, CREATE_DUMB, &mut huge) == -1 && ioctl(card, CREATE_DUMB, &mut wrap) == -1;
    println!("dri: hostile buffer sizes {sizes}");
    let Some(buffer) = card::buffer(card, 64, 64) else {
        println!("dri: hostile buffers: none, error {}", errno());
        return;
    };
    let (size, at) = (buffer.dumb.size as usize, buffer.offset);
    let rw = PROT_READ | PROT_WRITE;
    let refused = |got: isize, error: i32| got == -(error as isize);
    let mapping = refused(mmap(0, size, rw, MAP_SHARED, render, at), EACCES)
        && refused(mmap(0, size, rw, MAP_PRIVATE, card, at), EINVAL)
        && refused(mmap(0, size + 4096, rw, MAP_SHARED, card, at), EINVAL)
        && refused(mmap(0, size, rw, MAP_SHARED, card, 0), EINVAL)
        && mmap(0, size, rw, MAP_SHARED, card, u64::MAX - 4095) < 0
        && mmap(0, usize::MAX - 8192, rw, MAP_SHARED, card, at) < 0
        && mremap(buffer.at, size, size * 4, 1) == -1;
    println!("dri: hostile mappings {mapping}");
    // the kernel's copies into a mapping and out of an unmapped one
    let mut version = Version { name_len: 8, name: buffer.at as *mut u8, ..Default::default() };
    let into = ioctl(card, VERSION, &mut version) == 0 && buffer.pixel(0).load(Relaxed) != 0;
    munmap(buffer.at, size);
    let gone = failed_with(ioctl(card, VERSION, buffer.at as *mut u8), EFAULT);
    println!("dri: hostile copies with a mapping {}", into && gone);
    // another process cannot take the master away
    // SAFETY: the child asks and ends
    let child = unsafe { fork() };
    if child == 0 {
        let second = open(CARD, O_RDWR).unwrap_or(-1);
        let mut crtc = Crtc::default();
        let no = failed_with(ioctl(second, SETCRTC, &mut crtc), EACCES);
        // SAFETY: ends the child with its files open
        unsafe { _exit(if no { 0 } else { 1 }) }
    }
    let mut status = 1;
    // SAFETY: waits for the child just made
    unsafe { waitpid(child, &mut status, 0) };
    let master = ioctl(card, DROP_MASTER, std::ptr::null_mut::<u8>()) == 0
        && ioctl(card, SET_MASTER, std::ptr::null_mut::<u8>()) == 0;
    println!("dri: hostile second client {}, master given and taken {master}", status == 0);
    close(card);
}

/// Buffers until there is no more memory: errors, never a system without memory, and all of it comes back.
fn exhaust() {
    let mut rounds = [0usize; 2];
    for round in &mut rounds {
        let Some(card) = open(CARD, O_RDWR) else { break };
        // 64 MiB each; far more together than the machine has
        let mut held = Vec::new();
        while held.len() < 64 {
            let Some(buffer) = card::buffer(card, 4096, 4096) else { break };
            held.push(buffer);
        }
        *round = held.len();
        close(card);
        for buffer in held {
            munmap(buffer.at, buffer.dumb.size as usize);
        }
        // the driver frees an object when the device has let go of it, a moment later (as on Linux)
        sleep(500);
    }
    // the second round gets as much as the first (a buffer more or less): nothing was lost
    let [first, second] = rounds;
    println!("dri: hostile out of memory comes back {}", first < 64 && second + 1 >= first && first > 0);
}

fn descriptors(fd: i32) {
    let mut ok = true;
    for wrong in [-1, 0, fd, 12345] {
        let mut import = SyncobjHandle { fd: wrong, flags: 1, ..Default::default() };
        let mut prime = Prime { fd: wrong, ..Default::default() };
        ok &= ioctl(fd, SYNCOBJ_FD_TO_HANDLE, &mut import) == -1 && ioctl(fd, PRIME_FD_TO_HANDLE, &mut prime) == -1;
    }
    // without events a read waits (as on Linux), so without waiting here
    let Some(events) = open(RENDER, O_RDWR | O_NONBLOCK) else { return };
    let mut word = 0u64;
    ok &= failed_with(read(events, BAD[2] as *mut c_void, 64) as i32, EAGAIN);
    ok &= failed_with(read(events, (&mut word as *mut u64).cast(), 8) as i32, EAGAIN);
    close(events);
    println!("dri: hostile descriptors {ok}");
}

/// A wait for a fence that never comes: a signal ends it, and so does the end of the program.
fn waits(fd: i32) {
    let mut object = [0u32; 2];
    if ioctl(fd, SYNCOBJ_CREATE, object.as_mut_ptr()) != 0 {
        println!("dri: hostile waits: no syncobj");
        return;
    }
    let forever = || {
        let handles = object.as_ptr() as u64;
        let mut wait =
            SyncobjWait { handles, timeout: i64::MAX, count: 1, flags: WAIT_FOR_SUBMIT, ..Default::default() };
        ioctl(fd, SYNCOBJ_WAIT, &mut wait)
    };
    let mut ok = true;
    for (with_handler, number) in [(true, 10), (false, 9)] {
        // SAFETY: the child waits and ends
        let child = unsafe { fork() };
        if child == 0 {
            if with_handler {
                // SAFETY: a handler that does nothing, without restart of the call
                unsafe {
                    signal(number, nothing);
                    siginterrupt(number, 1);
                }
            }
            let interrupted = failed_with(forever(), EINTR);
            // SAFETY: ends the child
            unsafe { _exit(if interrupted { 3 } else { 4 }) }
        }
        sleep(300);
        let mut status = 0;
        // SAFETY: the child just made
        unsafe {
            kill(child, number);
            waitpid(child, &mut status, 0);
        }
        ok &= if with_handler { status >> 8 == 3 } else { status & 0x7F == 9 };
    }
    println!("dri: hostile endless waits are interrupted {ok}");
    ioctl(fd, SYNCOBJ_DESTROY, object.as_mut_ptr());
}

/// One thread closes what another uses; a child ends while a thread of it waits in the driver.
fn threads() {
    let mut ok = true;
    for _ in 0..20 {
        let Some(fd) = open(RENDER, O_RDWR) else {
            ok = false;
            break;
        };
        let user = std::thread::spawn(move || {
            for _ in 0..50 {
                let mut object = [0u32, SYNCOBJ_SIGNALED];
                if ioctl(fd, SYNCOBJ_CREATE, object.as_mut_ptr()) != 0 {
                    break;
                }
            }
        });
        close(fd);
        ok &= user.join().is_ok();
    }
    // SAFETY: the child starts a thread that waits, and ends
    let child = unsafe { fork() };
    if child == 0 {
        let fd = open(RENDER, O_RDWR).unwrap_or(-1);
        std::thread::spawn(move || {
            let mut object = [0u32; 2];
            ioctl(fd, SYNCOBJ_CREATE, object.as_mut_ptr());
            let handles = object.as_ptr() as u64;
            let mut wait =
                SyncobjWait { handles, timeout: i64::MAX, count: 1, flags: WAIT_FOR_SUBMIT, ..Default::default() };
            ioctl(fd, SYNCOBJ_WAIT, &mut wait);
        });
        sleep(300);
        // SAFETY: exit_group with a thread inside the driver
        unsafe { _exit(5) }
    }
    let mut status = 0;
    // SAFETY: the child just made
    unsafe { waitpid(child, &mut status, 0) };
    println!("dri: hostile threads {}", ok && status >> 8 == 5);
}
