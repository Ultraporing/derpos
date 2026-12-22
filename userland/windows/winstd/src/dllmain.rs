//! `hello-winstd dllmain`: `DllMain` and TLS callbacks at thread and process ends, `FreeLibrary`, and a `DllMain`
//! that returns FALSE. It needs `testdll.dll` beside it and `PLUG\peer.dll`, a copy of it. The output is the same on
//! Windows and on DerpOS.

use std::ffi::{CStr, c_char, c_void};

type Module = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> Module;
    fn FreeLibrary(module: Module) -> i32;
    fn GetProcAddress(module: Module, name: *const c_char) -> *mut c_void;
    fn GetModuleHandleA(name: *const c_char) -> Module;
    fn GetLastError() -> u32;
}

/// The function `name` of the module, called with `argument`.
fn ask(module: Module, name: &CStr, argument: u32) -> u32 {
    // SAFETY: the functions of testdll that take one number or none
    unsafe {
        let address = GetProcAddress(module, name.as_ptr());
        assert!(!address.is_null());
        std::mem::transmute::<*mut c_void, extern "system" fn(u32) -> u32>(address)(argument)
    }
}

fn load() -> Module {
    // SAFETY: a name that ends in a zero
    unsafe { LoadLibraryA(c"PLUG\\peer.dll".as_ptr()) }
}

fn loaded() -> bool {
    // SAFETY: as above
    !unsafe { GetModuleHandleA(c"peer.dll".as_ptr()) }.is_null()
}

/// (thread attaches, thread detaches) of `DllMain` and of the TLS callback.
fn thread_calls(module: Module) -> [u32; 4] {
    let main = |reason| ask(module, c"zmain_calls", reason);
    let callback = |reason| ask(module, c"zcallback_calls", reason);
    [main(2), main(3), callback(2), callback(3)]
}

pub fn run() {
    // SAFETY: nothing else runs yet
    unsafe { std::env::set_var("DERP_DLL_TRACE", "1") };
    let peer = load();
    println!("loaded: {} {}", !peer.is_null(), ask(peer, c"zmain_calls", 1));
    let before = thread_calls(peer);
    std::thread::spawn(|| {}).join().unwrap();
    let after = thread_calls(peer);
    println!("a thread: {:?}", std::array::from_fn::<u32, 4, _>(|i| after[i] - before[i]));

    // two loads, two frees; the first free keeps it
    let again = load();
    println!("again: {}", again == peer);
    // SAFETY: handles that LoadLibrary gave
    unsafe {
        println!("free one: {} {}", FreeLibrary(again), loaded());
        println!("counter: {}", ask(peer, c"counter", 0));
        println!("free the last: {}", FreeLibrary(peer));
    }
    println!("gone: {}", !loaded());
    let fresh = load();
    println!("loaded anew: {} {}", ask(fresh, c"counter", 0), ask(fresh, c"zmain_calls", 1));
    // SAFETY: as above
    println!("free: {}", unsafe { FreeLibrary(fresh) });

    // SAFETY: one thread
    unsafe { std::env::set_var("DERP_DLL_REFUSE", "1") };
    let refused = load();
    // SAFETY: no preconditions
    let error = unsafe { GetLastError() };
    println!("refused: {} {error} {}", refused.is_null(), !loaded());
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("dllrefused").output().unwrap();
    println!("program with a refusing DLL: {:#x}", child.status.code().unwrap_or(0));
    // SAFETY: one thread
    unsafe { std::env::remove_var("DERP_DLL_REFUSE") };
    println!("loads again: {}", !load().is_null());
    println!("dllmain: done");
}
