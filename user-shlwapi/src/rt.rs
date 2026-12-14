//! The C functions the compiler calls. There is no C runtime here, and plain loops would be turned back into calls of
//! the very same functions, hence the string instructions.

use core::arch::asm;
use core::ffi::{c_char, c_void};

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    // rsi and rdi belong to the caller under the Windows convention
    unsafe {
        asm!("push rsi", "push rdi", "mov rdi, {to}", "mov rsi, {from}", "rep movsb", "pop rdi", "pop rsi",
            to = in(reg) to, from = in(reg) from, inout("rcx") n => _);
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize).wrapping_sub(from as usize) >= n {
        return unsafe { memcpy(to, from, n) };
    }
    // the ranges overlap with `to` behind: copy from the end
    unsafe {
        asm!("push rsi", "push rdi", "mov rdi, {to}", "mov rsi, {from}", "std", "rep movsb", "cld", "pop rdi",
            "pop rsi", to = in(reg) to.cast::<u8>().add(n - 1), from = in(reg) from.cast::<u8>().add(n - 1), inout("rcx") n => _);
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, byte: i32, n: usize) -> *mut c_void {
    unsafe {
        asm!("push rdi", "mov rdi, {to}", "rep stosb", "pop rdi",
            to = in(reg) to, in("al") byte as u8, inout("rcx") n => _);
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (a.cast::<u8>().add(i).read_volatile(), b.cast::<u8>().add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn strlen(text: *const c_char) -> usize {
    let mut n = 0;
    while unsafe { text.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

#[unsafe(no_mangle)]
unsafe extern "C" fn wcslen(text: *const u16) -> usize {
    let mut n = 0;
    while unsafe { text.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

/// The linker wants these two from the C runtime because of the prebuilt `core`; nothing unwinds (panic = abort) and
/// nothing here uses floating point.
#[unsafe(no_mangle)]
static _fltused: i32 = 0;

#[unsafe(no_mangle)]
extern "C" fn __CxxFrameHandler3() -> i32 {
    1 // ExceptionContinueSearch
}
