//! What a program may not get: write access to a read-only buffer, more memory than its limit, the screen while its
//! console is not shown, a descriptor that is another call's, a kernel address in `st_ino`.

use super::abi::*;
use super::card;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

unsafe extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn mprotect(address: isize, length: usize, protection: i32) -> i32;
    fn dup(fd: i32) -> i32;
    fn dup2(old: i32, new: i32) -> i32;
    fn _exit(code: i32) -> !;
}

const EBADF: i32 = 9;
const EBUSY: i32 = 16;
const ENOMEM: i32 = 12;
const RW: i32 = PROT_READ | PROT_WRITE;

fn sleep(milliseconds: u64) {
    std::thread::sleep(std::time::Duration::from_millis(milliseconds));
}

/// The buffer's dma-buf, writable or not.
fn export(card: i32, handle: u32, flags: i32) -> Option<i32> {
    let mut prime = Prime { handle, flags: flags as u32, fd: -1 };
    (ioctl(card, PRIME_HANDLE_TO_FD, &mut prime) == 0).then_some(prime.fd)
}

pub fn run() {
    let Some(card) = open(CARD, O_RDWR) else {
        println!("dri: security needs the card, error {}", errno());
        return;
    };
    let (Some(first), Some(second)) = (card::buffer(card, 64, 64), card::buffer(card, 64, 64)) else {
        println!("dri: security: no buffers, error {}", errno());
        return;
    };
    read_only(card, &first, &second);
    inodes(card, &first, &second);
    reservations(card, first.dumb.handle);
    close(card);
}

/// A dma-buf exported without write access stays read only, whatever mmap and mprotect ask.
fn read_only(card: i32, buffer: &card::Buffer, other: &card::Buffer) {
    let size = buffer.dumb.size as usize;
    let Some(fd) = export(card, buffer.dumb.handle, O_CLOEXEC) else {
        println!("dri: security: no read-only dma-buf, error {}", errno());
        return;
    };
    let refused = mmap(0, size, RW, MAP_SHARED, fd, 0) == -(EACCES as isize);
    let at = mmap(0, size, PROT_READ, MAP_SHARED, fd, 0);
    // SAFETY: mprotect of the mapping just made
    let protect = |protection| unsafe { mprotect(at, size, protection) };
    let kept = at > 0
        && protect(RW) == -1
        && errno() == EACCES
        && protect(0) == 0
        && protect(RW) == -1
        && protect(PROT_READ) == 0;
    // SAFETY: the child writes to the read-only page and is ended for it
    let child = unsafe { fork() };
    if child == 0 {
        if protect(RW) == 0 {
            // SAFETY: ends the child
            unsafe { _exit(1) }
        }
        // SAFETY: a write the CPU has to refuse
        unsafe {
            (at as *mut u32).write_volatile(1);
            _exit(2)
        }
    }
    let mut status = 0;
    // SAFETY: waits for the child just made
    unsafe { waitpid(child, &mut status, 0) };
    println!("dri: security read-only stays so {}", refused && kept && status & 0x7F == 11);
    munmap(at, size);
    close(fd);
    // a writable export may get the right back; another buffer, since an export is cached with its rights
    let writable = export(card, other.dumb.handle, O_CLOEXEC | O_RDWR).map(|fd| {
        let at = mmap(0, size, PROT_READ, MAP_SHARED, fd, 0);
        // SAFETY: mprotect of the mapping just made
        let ok = at > 0 && unsafe { mprotect(at, size, RW) } == 0;
        munmap(at, size);
        close(fd);
        ok
    });
    println!("dri: security writable export {}", writable == Some(true));
}

/// st_ino of a descriptor: (number)
fn inode(fd: i32) -> u64 {
    let mut out = [0u64; 18];
    // SAFETY: fstat fills 144 bytes
    unsafe { super::abi::syscall(5, fd, out.as_mut_ptr()) };
    out[1]
}

fn inodes(card: i32, first: &card::Buffer, second: &card::Buffer) {
    let (Some(one), Some(again), Some(other)) = (
        export(card, first.dumb.handle, O_CLOEXEC),
        export(card, first.dumb.handle, O_CLOEXEC),
        export(card, second.dumb.handle, O_CLOEXEC),
    ) else {
        println!("dri: security: no dma-bufs, error {}", errno());
        return;
    };
    // SAFETY: dup
    let copy = unsafe { dup(one) };
    let (a, b) = (inode(one), inode(other));
    let ok = a == inode(copy) && a == inode(again) && a != b && a < 1 << 62 && b < 1 << 62;
    println!("dri: security inode numbers {ok}");
    for fd in [one, again, other, copy] {
        close(fd);
    }
}

/// One thread exports (which reserves a number, then fills it) while another closes and replaces numbers.
fn reservations(card: i32, handle: u32) {
    let done = AtomicBool::new(false);
    let legal = std::thread::scope(|scope| {
        let exporter = scope.spawn(|| {
            for _ in 0..3000 {
                if let Some(fd) = export(card, handle, O_CLOEXEC) {
                    close(fd);
                }
            }
            done.store(true, Ordering::Release);
        });
        let mut legal = true;
        while !done.load(Ordering::Acquire) {
            for n in card + 1..card + 4 {
                // SAFETY: dup2 onto a number that may be anything
                let got = unsafe { dup2(card, n) };
                legal &= got == n || errno() == EBUSY;
                let closed = close(n);
                legal &= closed == 0 || errno() == EBUSY || errno() == EBADF;
            }
        }
        exporter.join().is_ok() && legal
    });
    let after = export(card, handle, O_CLOEXEC).is_some_and(|fd| close(fd) == 0);
    println!("dri: security reserved numbers {}", legal && after);
}

/// Run with a small memory limit (`limits program 128`): buffers and mappings count against it, also buffers whose
/// card file is closed.
pub fn budget() {
    shared_with_children();
    let held = buffers(64);
    let mut error = LAST.load(Relaxed);
    // 16 MiB each
    let buffers = !held.is_empty() && held.len() < 8 && error == ENOMEM;
    println!("dri: budget counts buffers {buffers} ({})", held.len());
    let mut maps = Vec::new();
    if let Some(&fd) = held.first() {
        while maps.len() < 64 {
            let at = mmap(0, 16 << 20, PROT_READ, MAP_SHARED, fd, 0);
            if at < 0 {
                error = -at as i32;
                break;
            }
            maps.push(at);
        }
    }
    let mappings = !maps.is_empty() && maps.len() <= 8 && error == ENOMEM;
    println!("dri: budget counts mappings {mappings} ({})", maps.len());
    // at the limit a mapping may still take the place of one of the program's own
    if let (Some(&fd), Some(&at)) = (held.first(), maps.first()) {
        let fixed = mmap(at as usize, 16 << 20, PROT_READ, MAP_SHARED | MAP_FIXED, fd, 0);
        println!("dri: budget lets a mapping be replaced {}", fixed == at);
    }
    maps.into_iter().for_each(|at| {
        munmap(at, 16 << 20);
    });
    held.into_iter().for_each(|fd| {
        close(fd);
    });
    sleep(500);
    let card = open(CARD, O_RDWR).unwrap_or(-1);
    let again = card::buffer(card, 2048, 2048).is_some();
    println!("dri: budget given back {again}");
}

/// Up to `most` dma-bufs of 16 MiB, their card files closed.
fn buffers(most: usize) -> Vec<i32> {
    let mut held = Vec::new();
    while held.len() < most {
        let Some(card) = open(CARD, O_RDWR) else { break };
        let mut dumb = Dumb { width: 2048, height: 2048, bpp: 32, ..Default::default() };
        let made = (ioctl(card, CREATE_DUMB, &mut dumb) == 0).then(|| export(card, dumb.handle, O_CLOEXEC | O_RDWR));
        let error = errno();
        close(card);
        match made.flatten() {
            Some(fd) => held.push(fd),
            None => {
                LAST.store(error, Relaxed);
                break;
            }
        }
    }
    held
}

static LAST: AtomicI32 = AtomicI32::new(0);

/// What a parent holds is missing in its child's budget: a fork gives no second one.
fn shared_with_children() {
    let held = buffers(4);
    // SAFETY: the child makes buffers and ends
    let child = unsafe { fork() };
    if child == 0 {
        let more = buffers(16).len();
        // SAFETY: ends the child
        unsafe { _exit(more as i32) }
    }
    let mut status = 0;
    // SAFETY: waits for the child just made
    unsafe { waitpid(child, &mut status, 0) };
    let more = status >> 8;
    println!("dri: budget shared with a child {} ({more})", held.len() == 4 && status & 0x7F == 0 && more < 4);
    held.into_iter().for_each(|fd| {
        close(fd);
    });
    sleep(500);
}

/// Holds the screen while the console is switched away and back.
pub fn hold() {
    let Some(screen) = card::screen() else {
        println!("dri: no screen, error {}", errno());
        return;
    };
    let (width, height) = (screen.mode.horizontal[0] as u32, screen.mode.vertical[0] as u32);
    let Some(picture) = card::buffer(screen.fd, width, height) else {
        println!("dri: no buffer, error {}", errno());
        return;
    };
    (0..picture.dumb.size as usize / 4).for_each(|i| picture.pixel(i).store(0x0030_70C0, Relaxed));
    card::set(&screen, picture.framebuffer);
    println!("dri: holding");
    let wait = |done: &dyn Fn() -> bool| {
        (0..300).any(|_| {
            sleep(100);
            done()
        })
    };
    let lost = wait(&|| card::set(&screen, picture.framebuffer) == -1 && errno() == EACCES);
    let master = || ioctl(screen.fd, SET_MASTER, std::ptr::null_mut::<u8>()) == 0;
    let refused = !master() && errno() == EACCES;
    let back = wait(&|| master()) && card::set(&screen, picture.framebuffer) == 0;
    println!("dri: hold lost {lost}, refused while away {refused}, back {back}");
    sleep(3000);
    // not the words of `show`: a test waits for each
    println!("dri: hold done");
}
