//! A small Windows DLL for testing LoadLibrary and GetProcAddress on DerpOS; it needs no runtime.
#![no_std]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

static mut COUNTER: i32 = 0;

/// DLL_PROCESS_ATTACH (1) starts the counter at 100, so that a test sees that the loader called this.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut u8, reason: u32, _reserved: *mut u8) -> i32 {
    if reason == 1 {
        unsafe { COUNTER = 100 };
    }
    1
}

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

// Implicit thread local storage and a TLS callback by hand: the C runtime that usually supplies the TLS directory
// (`_tls_used`) is not linked.

#[repr(C)]
struct TlsDirectory {
    start: *const u8,
    end: *const u8,
    index: *mut u32,
    callbacks: *const Option<extern "system" fn(*mut u8, u32, *mut u8)>,
    zero_fill: u32,
    characteristics: u32,
}

// SAFETY: read only, by the loader
unsafe impl Sync for TlsDirectory {}

struct Callbacks([Option<extern "system" fn(*mut u8, u32, *mut u8)>; 2]);
// SAFETY: as above
unsafe impl Sync for Callbacks {}

/// What a thread's storage starts with: a counter.
#[unsafe(link_section = ".tls$B")]
static mut TEMPLATE: [u32; 4] = [1000, 0, 0, 0];

#[unsafe(no_mangle)]
static mut _tls_index: u32 = 0;

static mut ATTACHED: u32 = 0;

extern "system" fn on_load(_module: *mut u8, reason: u32, _reserved: *mut u8) {
    if reason == 1 {
        unsafe { ATTACHED += 1 };
    }
}

static CALLBACKS: Callbacks = Callbacks([Some(on_load), None]);

#[unsafe(no_mangle)]
#[used]
#[unsafe(link_section = ".rdata$T")]
static _tls_used: TlsDirectory = TlsDirectory {
    start: (&raw const TEMPLATE).cast(),
    end: (&raw const TEMPLATE).wrapping_add(1).cast(),
    index: &raw mut _tls_index,
    callbacks: CALLBACKS.0.as_ptr(),
    zero_fill: 64,
    characteristics: 0,
};

/// This thread's storage: `gs:[0x58]` is the array of blocks, one per module.
fn storage() -> *mut u32 {
    let array: *const *mut u32;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly));
        *array.add(core::ptr::read_volatile(&raw const _tls_index) as usize)
    }
}

/// Counts in this thread's own storage.
#[unsafe(no_mangle)]
pub extern "system" fn tls_bump() -> u32 {
    let counter = storage();
    unsafe {
        *counter += 1;
        *counter
    }
}

/// How often the TLS callback ran for the process.
#[unsafe(no_mangle)]
pub extern "system" fn tls_attached() -> u32 {
    unsafe { ATTACHED }
}

/// An import: Windows sets up thread local storage only for a DLL that has one.
#[unsafe(no_mangle)]
pub extern "system" fn thread() -> u32 {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // SAFETY: no preconditions
    unsafe { GetCurrentThreadId() }
}

/// `add` (number 4) through an import from `testdll.dll`: that is this DLL itself, so the loader has to know a DLL
/// before it fills its imports. The copies under other names import it from the first one.
#[unsafe(no_mangle)]
pub extern "system" fn own_import(a: i32, b: i32) -> i32 {
    #[link(name = "testdll", kind = "raw-dylib")]
    unsafe extern "system" {
        #[link_ordinal(4)]
        fn add_by_number(a: i32, b: i32) -> i32;
    }
    // SAFETY: it only adds
    unsafe { add_by_number(a, b) }
}
