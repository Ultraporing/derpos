//! A Windows program for DerpOS's PE loader: no C runtime, only kernel32 imports (raw-dylib).
#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    unsafe { ExitProcess(99) }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ExitProcess(code: u32) -> !;
    fn GetStdHandle(which: u32) -> isize;
    fn WriteFile(handle: isize, buffer: *const u8, count: u32, written: *mut u32, overlapped: *mut u8) -> i32;
    fn ReadFile(handle: isize, buffer: *mut u8, count: u32, read: *mut u32, overlapped: *mut u8) -> i32;
    fn CreateFileA(name: *const u8, access: u32, share: u32, security: *mut u8, disposition: u32, flags: u32, template: isize) -> isize;
    fn CloseHandle(handle: isize) -> i32;
    fn GetFileSize(handle: isize, high: *mut u32) -> u32;
    fn GetCommandLineA() -> *const u8;
    fn VirtualAlloc(address: *mut u8, size: usize, kind: u32, protection: u32) -> *mut u8;
}

// What a program without a C runtime has to provide for the linker and the compiler.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

#[unsafe(no_mangle)]
pub extern "C" fn __CxxFrameHandler3() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    unsafe { core::arch::asm!("rep movsb", inout("rcx") n => _, inout("rdi") to => _, inout("rsi") from => _, options(nostack)) };
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    unsafe { core::arch::asm!("rep stosb", inout("rcx") n => _, inout("rdi") to => _, in("al") value as u8, options(nostack)) };
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    let mut i = 0;
    while i < n {
        let (x, y) = unsafe { (core::ptr::read_volatile(a.add(i)), core::ptr::read_volatile(b.add(i))) };
        if x != y {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    let s = s as *const u8;
    let mut n = 0;
    while unsafe { core::ptr::read_volatile(s.add(n)) } != 0 {
        n += 1;
    }
    n
}

fn out(text: &[u8]) {
    let mut written = 0;
    unsafe { WriteFile(GetStdHandle(0xFFFF_FFF5), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut()) };
}

fn number(mut n: u32, into: &mut [u8; 12]) -> &[u8] {
    let mut at = 12;
    loop {
        at -= 1;
        into[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &into[at..];
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    out(b"Hello from a Windows program\r\n");
    // the command line, as it came
    unsafe {
        let mut p = GetCommandLineA();
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        out(b"command line: ");
        out(core::slice::from_raw_parts(p, n));
        out(b"\r\n");
        p = core::ptr::null();
        let _ = p;
        // read a file
        let file = CreateFileA(b"HELLO.TXT\0".as_ptr(), 0x8000_0000, 1, core::ptr::null_mut(), 3, 0x80, 0);
        if file != -1 {
            let size = GetFileSize(file, core::ptr::null_mut());
            let memory = VirtualAlloc(core::ptr::null_mut(), 4096, 0x3000, 4);
            let mut read = 0;
            ReadFile(file, memory, 4096, &mut read, core::ptr::null_mut());
            CloseHandle(file);
            let mut digits = [0u8; 12];
            out(b"HELLO.TXT has ");
            out(number(size, &mut digits));
            out(b" bytes: ");
            out(core::slice::from_raw_parts(memory, read as usize));
        } else {
            out(b"HELLO.TXT not found\r\n");
        }
        // write a file
        let made = CreateFileA(b"WINOUT.TXT\0".as_ptr(), 0x4000_0000, 0, core::ptr::null_mut(), 2, 0x80, 0);
        if made != -1 {
            let text = b"written by a Windows program\n";
            let mut written = 0;
            WriteFile(made, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
            CloseHandle(made);
        }
    }
    unsafe { ExitProcess(7) }
}
