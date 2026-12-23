//! The C functions on memory and strings that need no system, for programs without a C runtime of their own (and for
//! the copies the compiler makes here). They have unwind information: a fault in them, or an exception in a function
//! `_initterm` calls, reaches the handlers of the program.

use core::arch::global_asm;
use core::ffi::{c_char, c_void};

global_asm!(
    ".text",
    // memcpy(to, from, count) and memmove, which copies backwards if the end of `from` would be overwritten
    ".globl memcpy",
    ".globl memmove",
    ".seh_proc memmove",
    "memcpy:",
    "memmove:",
    "push rdi",
    ".seh_pushreg rdi",
    "push rsi",
    ".seh_pushreg rsi",
    ".seh_endprologue",
    "mov rax, rcx",
    "mov rdi, rcx",
    "mov rsi, rdx",
    "mov rcx, r8",
    "mov rdx, rdi",
    "sub rdx, rsi",
    "cmp rdx, rcx", // unsigned: a destination below the source is far away
    "jb 2f",
    "rep movsb",
    "jmp 3f",
    "2:",
    "std",
    "lea rdi, [rdi + rcx - 1]",
    "lea rsi, [rsi + rcx - 1]",
    "rep movsb",
    "cld",
    "3:",
    "pop rsi",
    "pop rdi",
    "ret",
    ".seh_endproc",
    ".globl memset",
    ".seh_proc memset",
    "memset:",
    "push rdi",
    ".seh_pushreg rdi",
    ".seh_endprologue",
    "mov r9, rcx",
    "mov rdi, rcx",
    "mov eax, edx",
    "mov rcx, r8",
    "rep stosb",
    "mov rax, r9",
    "pop rdi",
    "ret",
    ".seh_endproc",
    // the linker exports them
    ".section .drectve,\"yn\"",
    ".ascii \" /EXPORT:memcpy /EXPORT:memmove /EXPORT:memset\"",
    ".text",
);

type Start = Option<unsafe extern "system" fn() -> i32>;

/// Calls the functions of a table (constructors of a program), without the empty places.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _initterm(mut at: *const Start, end: *const Start) {
    while at < end {
        if let Some(start) = unsafe { at.read() } {
            unsafe { start() };
        }
        at = at.wrapping_add(1);
    }
}

/// The same, but stops at the first function that does not return 0, and returns that value.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _initterm_e(mut at: *const Start, end: *const Start) -> i32 {
    while at < end {
        if let Some(start) = unsafe { at.read() } {
            let error = unsafe { start() };
            if error != 0 {
                return error;
            }
        }
        at = at.wrapping_add(1);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(text: *const c_char) -> usize {
    let mut length = 0;
    while unsafe { text.add(length).read() } != 0 {
        length += 1;
    }
    length
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn strcmp(mut a: *const u8, mut b: *const u8) -> i32 {
    loop {
        let (x, y) = unsafe { (a.read(), b.read()) };
        if x != y || x == 0 {
            return i32::from(x) - i32::from(y);
        }
        (a, b) = (a.wrapping_add(1), b.wrapping_add(1));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn memchr(mut at: *const u8, byte: i32, count: usize) -> *const c_void {
    for _ in 0..count {
        if unsafe { at.read() } == byte as u8 {
            return at.cast();
        }
        at = at.wrapping_add(1);
    }
    core::ptr::null()
}
