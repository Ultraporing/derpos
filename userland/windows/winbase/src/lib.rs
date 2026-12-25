//! `derpbase.dll`: functions of `kernel32`, `advapi32` and `user32` that DerpOS runs in the program (user mode) instead of in
//! the kernel. Built by the kernel's build.rs; the loader points the names in `USER_NAMES` (modulenames.rs) here.
//! `PlaySound` (playsound.rs) is here too: it is the program's own files, memory and threads on top of `waveOut`.
//! `InitOnceExecuteOnce` calls back into the program, which a system call could only do with contortions. The
//! behaviour follows what Windows prints for `hello-winstd once`.
#![no_std]
// the loops of strlen and memset must not become calls of themselves
#![no_builtins]

mod accel;
mod cmem;
mod dialog;
mod fibers;
mod msgbox;
mod playsound;
mod resources;
mod seh;
mod user32;

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WaitOnAddress(address: *const usize, compare: *const usize, size: usize, milliseconds: u32) -> i32;
    fn WakeByAddressAll(address: *const usize);
    fn SetLastError(code: u32);
}

// An INIT_ONCE is one word: these states, or the context with DONE in its two low bits.
const IDLE: usize = 0;
const PENDING: usize = 1;
const DONE: usize = 2;
const PENDING_ASYNC: usize = 3;

const CHECK_ONLY: u32 = 1;
const ASYNC: u32 = 2;
const FAILED: u32 = 4;

const GEN_FAILURE: u32 = 31;
const INVALID_PARAMETER: u32 = 87;

fn fail(code: u32) -> i32 {
    unsafe { SetLastError(code) };
    0
}

/// # Safety
/// `once` points to an INIT_ONCE of the program.
unsafe fn word<'a>(once: *mut usize) -> &'a AtomicUsize {
    unsafe { AtomicUsize::from_ptr(once) }
}

/// Stores `value` if put out, for the arguments that may be null.
unsafe fn put<T>(to: *mut T, value: T) {
    if !to.is_null() {
        unsafe { to.write(value) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitOnceInitialize(once: *mut usize) {
    unsafe { word(once) }.store(IDLE, Ordering::Release);
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitOnceBeginInitialize(
    once: *mut usize,
    flags: u32,
    pending: *mut i32,
    context: *mut usize,
) -> i32 {
    if flags & !(CHECK_ONLY | ASYNC) != 0 || flags == CHECK_ONLY | ASYNC {
        return fail(INVALID_PARAMETER);
    }
    let state = unsafe { word(once) };
    loop {
        let now = state.load(Ordering::Acquire);
        if now & 3 == DONE {
            unsafe {
                put(pending, 0);
                put(context, now & !3);
            }
            return 1;
        }
        if flags == CHECK_ONLY {
            return fail(GEN_FAILURE);
        }
        let mine = if flags == ASYNC { PENDING_ASYNC } else { PENDING };
        match now {
            IDLE => {
                if state.compare_exchange(IDLE, mine, Ordering::AcqRel, Ordering::Relaxed).is_err() {
                    continue;
                }
            }
            PENDING_ASYNC if flags == ASYNC => {}
            PENDING if flags == 0 => {
                unsafe { WaitOnAddress(once, &now, size_of::<usize>(), u32::MAX) };
                continue;
            }
            _ => return fail(GEN_FAILURE),
        }
        unsafe { put(pending, 1) };
        return 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitOnceComplete(once: *mut usize, flags: u32, context: usize) -> i32 {
    let bad = flags & !(ASYNC | FAILED) != 0 || flags == ASYNC | FAILED || context & 3 != 0;
    if bad || (flags == FAILED && context != 0) {
        return fail(INVALID_PARAMETER);
    }
    let from = if flags == ASYNC { PENDING_ASYNC } else { PENDING };
    let to = if flags == FAILED { IDLE } else { context | DONE };
    if unsafe { word(once) }.compare_exchange(from, to, Ordering::AcqRel, Ordering::Relaxed).is_err() {
        return fail(GEN_FAILURE);
    }
    unsafe { WakeByAddressAll(once) };
    1
}

type Callback = unsafe extern "system" fn(*mut usize, *mut c_void, *mut usize) -> i32;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitOnceExecuteOnce(
    once: *mut usize,
    call: Callback,
    parameter: *mut c_void,
    context: *mut usize,
) -> i32 {
    let mut pending = 0;
    if unsafe { InitOnceBeginInitialize(once, 0, &mut pending, context) } == 0 {
        return 0;
    }
    if pending == 0 {
        return 1;
    }
    let mut own = 0;
    let context = if context.is_null() { &raw mut own } else { context };
    let done = unsafe { call(once, parameter, context) } != 0;
    let (flags, value) = if done { (0, unsafe { context.read() }) } else { (FAILED, 0) };
    (unsafe { InitOnceComplete(once, flags, value) } != 0 && done) as i32
}

// Event tracing (ETW): providers register and write, nothing is recorded.

#[unsafe(no_mangle)]
pub unsafe extern "system" fn EventRegister(_provider: usize, _callback: usize, _ctx: usize, out: *mut u64) -> u32 {
    unsafe { put(out, 1) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventUnregister(_handle: u64) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventWrite(_handle: u64, _event: usize, _count: u32, _data: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventWriteTransfer(_h: u64, _e: usize, _a: usize, _r: usize, _n: u32, _d: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventSetInformation(_handle: u64, _class: u32, _data: usize, _length: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventEnabled(_handle: u64, _event: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventProviderEnabled(_handle: u64, _level: u8, _keyword: u64) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn EventActivityIdControl(_code: u32, _id: usize) -> u32 {
    0
}
