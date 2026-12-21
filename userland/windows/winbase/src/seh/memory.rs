//! `memcpy`, which the compiler calls for the copies of a context. The DLL has no C runtime to link.

use core::arch::naked_asm;
use core::ffi::c_void;

/// memcpy(destination, source, count): copies forwards; the regions do not overlap.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn memcpy(_destination: *mut c_void, _source: *const c_void, _count: usize) -> *mut c_void {
    naked_asm!(
        "push rdi",
        "push rsi",
        "mov rax, rcx",
        "mov rdi, rcx",
        "mov rsi, rdx",
        "mov rcx, r8",
        "rep movsb",
        "pop rsi",
        "pop rdi",
        "ret",
    )
}
