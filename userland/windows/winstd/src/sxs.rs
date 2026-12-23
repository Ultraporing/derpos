//! `sxs.exe sxs`, with a manifest beside it that names the Visual C++ 2008 runtime: the DLL comes from the WinSxS
//! folder of the installed Windows. The test puts the test DLL there under the runtime's name.

use std::ffi::{CStr, c_char, c_void};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetModuleFileNameA(module: *mut c_void, buffer: *mut u8, size: u32) -> u32;
    fn GetLastError() -> u32;
}

pub fn run() {
    unsafe {
        let module = LoadLibraryA(c"msvcr90.dll".as_ptr());
        if module.is_null() {
            println!("sxs: not loaded, error {}", GetLastError());
            return;
        }
        let mut path = [0u8; 260];
        GetModuleFileNameA(module, path.as_mut_ptr(), 260);
        let add = GetProcAddress(module, c"add".as_ptr());
        let add: extern "system" fn(i32, i32) -> i32 = std::mem::transmute(add);
        println!("sxs: add {} from {}", add(20, 22), CStr::from_bytes_until_nul(&path).unwrap().to_string_lossy());
    }
}
