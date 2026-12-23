//! Addresses at the very end of memory: adding to them must not overflow in the system.

use std::ffi::c_void;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExA(class: *const c_void) -> u16;
    fn DispatchMessageW(message: *const c_void) -> isize;
    fn GetSysColorBrush(index: i32) -> *mut c_void;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreatePipe(read: *mut usize, write: *mut usize, attributes: *const c_void, size: u32) -> i32;
}

pub fn run() {
    let end = usize::MAX as *const c_void;
    let (mut read, mut write) = (0, 0);
    unsafe {
        RegisterClassExA(end);
        DispatchMessageW(end);
        GetSysColorBrush(-1);
        CreatePipe(&mut read, &mut write, end, 0);
    }
    println!("badptr: done");
}
