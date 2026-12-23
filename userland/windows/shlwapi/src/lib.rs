//! DerpOS's own `shlwapi.dll`: the path and string functions Windows programs expect from it. It runs in the
//! program (user mode), so the kernel never sees these strings. The kernel's build.rs compiles this file with
//! rustc alone and the loader serves the result for every import of `shlwapi` (`winapi/dll.rs`). The behaviour
//! follows what Windows prints for `hello-winstd shlwapi`.
#![no_std]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

mod edit;
mod join;
mod path;
mod rt;
mod strings;
mod text;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut u8, _reason: u32, _reserved: *mut u8) -> i32 {
    1
}
