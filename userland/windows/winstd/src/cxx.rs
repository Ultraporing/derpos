//! `hello-winstd cxx`: C++ exceptions of code that Microsoft's compiler made (`cxx.cpp`), with both kinds of tables,
//! and panics of Rust, which use the same frame handler. The output is the same on Windows and DerpOS.

use std::ffi::{CStr, c_char};
use std::sync::atomic::Ordering;

use crate::seh::{CODE, MODE, seh_try};

unsafe extern "C" {
    fn cxx3();
    fn cxx4();
    fn cxx3_foreign();
    fn cxx4_foreign();
    fn cxx3_noexcept();
    fn cxx4_noexcept();
}

#[unsafe(no_mangle)]
extern "C" fn cxx_note(what: *const c_char, value: i64) {
    println!("{} {value}", unsafe { CStr::from_ptr(what) }.to_string_lossy());
}

extern "system" fn foreign3() {
    unsafe { cxx3_foreign() }
}

extern "system" fn foreign4() {
    unsafe { cxx4_foreign() }
}

struct Noisy(u32);

impl Drop for Noisy {
    fn drop(&mut self) {
        println!("dropped {} panicking {}", self.0, std::thread::panicking());
    }
}

fn panics() {
    std::panic::set_hook(Box::new(|_| ()));
    let caught = std::panic::catch_unwind(|| {
        let _outer = Noisy(1);
        let inner = std::panic::catch_unwind(|| {
            let _inner = Noisy(2);
            std::panic::panic_any(11u32);
        });
        println!("inner panic: {:?}", inner.unwrap_err().downcast_ref::<u32>());
        std::panic::panic_any("outer");
    });
    println!("outer panic: {:?}", caught.unwrap_err().downcast_ref::<&str>());
    let joined = std::thread::spawn(|| std::panic::panic_any(12u32)).join();
    println!("panic of a thread: {:?}", joined.unwrap_err().downcast_ref::<u32>());
    let _ = std::panic::take_hook();
}

pub fn run() {
    MODE.store(0, Ordering::SeqCst);
    for (name, all, foreign) in
        [("tables 3", cxx3 as unsafe extern "C" fn(), foreign3 as extern "system" fn()), ("tables 4", cxx4, foreign4)]
    {
        println!("{name}:");
        unsafe { all() };
        CODE.store(0, Ordering::SeqCst);
        println!("structured: {} code {:x}", unsafe { seh_try(foreign) }, CODE.load(Ordering::SeqCst));
    }
    println!("rust:");
    panics();
    println!("cxx: done");
}

/// `hello-winstd cxxnoexcept3`, `cxxnoexcept4`: an exception that leaves a noexcept function ends the program.
pub fn leave_noexcept(tables: u32) {
    println!("noexcept: throwing");
    unsafe { if tables == 3 { cxx3_noexcept() } else { cxx4_noexcept() } };
    println!("noexcept: still here");
}
