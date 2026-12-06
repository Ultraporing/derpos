//! A small Windows DLL for testing LoadLibrary and GetProcAddress on DerpOS; it needs no runtime.
#![no_std]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

static mut COUNTER: i32 = 0;

#[unsafe(no_mangle)]
pub extern "system" fn add(a: i32, b: i32) -> i32 {
    a + b
}

/// A different result each call: the DLL's own data works.
#[unsafe(no_mangle)]
pub extern "system" fn counter() -> i32 {
    unsafe {
        COUNTER += 1;
        COUNTER
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn greeting() -> *const u8 {
    b"hello from a DLL\0".as_ptr()
}
