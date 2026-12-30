//! The copies and fills the compiler makes: a 32 bit DLL has no C runtime to take them from.

use core::arch::asm;
use core::ffi::c_void;

/// # Safety
/// As the C function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void {
    // ESI is kept: the compiler may hold something in it
    unsafe {
        asm!(
            "xchg esi, {from}",
            "rep movsb",
            "xchg esi, {from}",
            from = inout(reg) from => _,
            inout("edi") to => _,
            inout("ecx") count => _,
        );
    }
    to
}

/// # Safety
/// As the C function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut c_void, value: i32, count: usize) -> *mut c_void {
    unsafe { asm!("rep stosb", inout("edi") to => _, inout("ecx") count => _, in("al") value as u8) };
    to
}

/// # Safety
/// As the C function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, count: usize) -> i32 {
    for i in 0..count {
        let (a, b) = unsafe { (a.cast::<u8>().add(i).read(), b.cast::<u8>().add(i).read()) };
        if a != b {
            return i32::from(a) - i32::from(b);
        }
    }
    0
}
