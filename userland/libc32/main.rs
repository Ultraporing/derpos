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
    }
    7
}
