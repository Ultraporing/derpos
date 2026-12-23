//! `hello-winstd tls`: a DLL's own thread local storage and TLS callback, and finding modules. The output is the same
//! on Windows and on DerpOS.

use std::ffi::{CStr, c_char, c_void};
use std::sync::mpsc;

type Module = *mut c_void;

unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> Module;
    fn GetProcAddress(module: Module, name: *const c_char) -> *mut c_void;
    fn DisableThreadLibraryCalls(module: Module) -> i32;
    fn GetModuleHandleExA(flags: u32, name: *const c_void, module: *mut Module) -> i32;
    fn GetModuleHandleExW(flags: u32, name: *const c_void, module: *mut Module) -> i32;
    fn GetLastError() -> u32;
}

const UNCHANGED: u32 = 2;
const FROM_ADDRESS: u32 = 4;

type Count = extern "system" fn() -> u32;

/// The exported function `name` of the module.
fn function(module: Module, name: &CStr) -> Count {
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    assert!(!address.is_null());
    unsafe { std::mem::transmute::<*mut c_void, Count>(address) }
}

pub fn run() {
    // a thread that exists before the DLL is loaded gets its storage too
    let (go, started) = mpsc::channel::<Count>();
    let early = std::thread::spawn(move || {
        let bump = started.recv().unwrap();
        (bump(), bump())
    });
    let module = unsafe { LoadLibraryA(c"testdll.dll".as_ptr()) };
    if module.is_null() {
        return println!("tls: not found");
    }
    let (bump, attached) = (function(module, c"tls_bump"), function(module, c"tls_attached"));
    println!("callback ran: {}", attached());
    println!("main: {} {}", bump(), bump());
    go.send(bump).unwrap();
    println!("early thread: {:?}", early.join().unwrap());
    let late = std::thread::spawn(move || (bump(), bump()));
    println!("late thread: {:?}", late.join().unwrap());
    println!("main again: {}", bump());
    println!("disable thread calls: {}", unsafe { DisableThreadLibraryCalls(module) });

    let mut found: Module = std::ptr::null_mut();
    let ok = unsafe { GetModuleHandleExA(UNCHANGED, c"testdll.dll".as_ptr().cast(), &mut found) };
    println!("by name: {ok} {}", found == module);
    let ok = unsafe { GetModuleHandleExA(UNCHANGED | FROM_ADDRESS, bump as *const c_void, &mut found) };
    println!("by address: {ok} {}", found == module);
    let ok = unsafe { GetModuleHandleExA(UNCHANGED | FROM_ADDRESS, run as *const c_void, &mut found) };
    println!("own address: {ok} {}", found != module && !found.is_null());
    let wide: Vec<u16> = "nothing.dll\0".encode_utf16().collect();
    let ok = unsafe { GetModuleHandleExW(UNCHANGED, wide.as_ptr().cast(), &mut found) };
    println!("missing: {ok} {} {}", found.is_null(), unsafe { GetLastError() });
    println!("tls: done");
}
