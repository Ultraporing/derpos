//! The memory functions the compiler may call: the DLL has no C runtime.

use core::ffi::c_void;

/// # Safety
/// As C's.
#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, value: i32, count: usize) -> *mut c_void {
    for i in 0..count {
        // SAFETY: the caller's range
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

/// # Safety
/// As C's.
#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void {
    for i in 0..count {
        // SAFETY: the caller's ranges
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read()) };
    }
    to
}
