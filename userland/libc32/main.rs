//! `XLIBC.ELF`: a static i386 Linux program with a real C library (musl, MIT licence), for the 32 bit part of the
//! regression test. It is kept built as `tools/fixtures/libc32.elf`, so that no further toolchain is needed. To
//! build it again, unpack `rust-std-<version>-i686-unknown-linux-musl` (static.rust-lang.org/dist) and run
//!
//!     rustc --edition 2024 --target i686-unknown-linux-musl --sysroot <unpacked>/rust-std-i686-unknown-linux-musl
//!         -C panic=abort -C opt-level=s -C strip=symbols -C relocation-model=static -C target-feature=+crt-static
//!         -C link-self-contained=yes -C linker-flavor=ld.lld -C linker=<rustc sysroot>/lib/rustlib/<host>/bin/rust-lld
//!         -o tools/fixtures/libc32.elf userland/libc32/main.rs
#![no_std]
#![no_main]

use core::ffi::{c_char, c_int};

#[link(name = "c", kind = "static")]
unsafe extern "C" {
    fn printf(format: *const c_char, ...) -> c_int;
    fn malloc(size: usize) -> *mut u8;
    fn free(memory: *mut u8);
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn __errno_location() -> *mut c_int;
    fn abort() -> !;
    fn syscall(number: c_int, ...) -> c_int;
    fn read(descriptor: c_int, buffer: *mut u8, count: usize) -> isize;
    fn close(descriptor: c_int) -> c_int;
    fn opendir(path: *const c_char) -> *mut u8;
    fn readdir(directory: *mut u8) -> *mut u8;
}

/// True if the last call failed with `errno` set to `code` (musl's `syscall` gives -1 and errno, not -errno).
unsafe fn refused(result: c_int, code: c_int) -> bool {
    unsafe { result == -1 && *__errno_location() == code }
}

fn word(good: bool) -> *const c_char {
    if good { c"ok".as_ptr() } else { c"BAD".as_ptr() }
}

/// The i386 system calls that C libraries use for files and time, one by one with their old numbers (stat64, the
/// 32 bit `lseek`, `_llseek`, `time`, `gettimeofday`, `clock_gettime`, `nanosleep`, `getdents64` through readdir).
unsafe fn files() -> u32 {
    unsafe {
        let mut bad = 0;
        let mut stat = [0u32; 24];
        let file = open(c"x86.elf".as_ptr(), 0);
        let size = if syscall(197, file, stat.as_mut_ptr()) == 0 { stat[11] } else { 0 };
        let regular = stat[4] & 0o170000 == 0o100000 && stat[12] == 0 && size >= 64;
        let mut by_path = [0u32; 24];
        let same = syscall(195, c"x86.elf".as_ptr(), by_path.as_mut_ptr()) == 0 && by_path[11] == size;
        bad += (!regular || !same) as u32;
        // end, back from the end, start; a position before the start is refused; a bad address too
        let end = syscall(19, file, 0, 2);
        let back = syscall(19, file, -4i32, 2);
        let mut magic = [0u8; 4];
        let start = syscall(19, file, 0, 0);
        let got = read(file, magic.as_mut_ptr(), 4);
        bad += (end as u32 != size || back as u32 != size - 4 || start != 0 || got != 4 || magic != *b"\x7fELF") as u32;
        bad += (!refused(syscall(19, file, -1i32, 0), 22)) as u32;
        let mut position = 0u64;
        let far = syscall(140, file, 0, 8, &mut position as *mut u64, 0); // _llseek to 8
        bad += (far != 0 || position != 8) as u32;
        let (high, mut unused) = (0xFFFF_FFF0u32, [0u32; 24]);
        bad += (!refused(syscall(197, file, high), 14) || !refused(syscall(195, high, unused.as_mut_ptr()), 14)) as u32;
        bad += !refused(syscall(195, c"nothing.there".as_ptr(), stat.as_mut_ptr()), 2) as u32;
        close(file);
        printf(c"libc: files %s size>0 %d\n".as_ptr(), word(bad == 0), (size > 0) as c_int);
        // time: a second count, the same from time() and gettimeofday(), and the clock moves over a nanosleep of 30 ms
        let (mut tv, mut before, mut after) = ([0u32; 2], [0u32; 2], [0u32; 2]);
        let now = syscall(13, 0);
        let seconds = syscall(78, tv.as_mut_ptr(), 0) == 0 && tv[0] as i32 - now <= 1;
        let sleep = [0u32, 30_000_000];
        syscall(265, 1, before.as_mut_ptr());
        let slept = syscall(162, sleep.as_ptr(), 0);
        syscall(265, 1, after.as_mut_ptr());
        let millis = |t: [u32; 2]| t[0] as u64 * 1000 + t[1] as u64 / 1_000_000;
        let moved = millis(after) - millis(before);
        let wrong =
            !refused(syscall(265, 99, before.as_mut_ptr()), 22) || !refused(syscall(265, 1, 0xFFFF_FFF0u32), 14);
        let sleeping = word(slept == 0 && (20..2000).contains(&moved));
        printf(c"libc: time %s sleep %s\n".as_ptr(), word(seconds && !wrong), sleeping);
        // readdir goes through getdents64
        let directory = opendir(c"/".as_ptr());
        let mut entries = 0;
        while !directory.is_null() && !readdir(directory).is_null() {
            entries += 1;
        }
        printf(c"libc: dir %s\n".as_ptr(), word(entries >= 3));
        bad
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { abort() }
}

/// Fills `size` bytes from the heap and adds them up again; 0 if there was no memory.
unsafe fn fill(size: usize) -> u32 {
    unsafe {
        let memory = malloc(size);
        if memory.is_null() {
            return 0;
        }
        for i in 0..size {
            memory.add(i).write_volatile(1);
        }
        let sum = (0..size).map(|i| memory.add(i).read_volatile() as u32).sum();
        free(memory);
        sum
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn main(_argc: c_int, _argv: *const *const c_char) -> c_int {
    unsafe {
        printf(c"libc: hello %d %.3f\n".as_ptr(), 32 as c_int, core::hint::black_box(2.5f64));
        // a small block comes from the heap, a big one from a mapping of its own
        printf(c"libc: heap %u %u\n".as_ptr(), fill(1000), fill(3 << 20));
        // errno lives in the thread local storage
        let file = open(c"nothing.there".as_ptr(), 0);
        printf(c"libc: open %d errno %d\n".as_ptr(), file, *__errno_location());
        files();
    }
    7
}
