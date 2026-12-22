//! `hello-winstd sehfault`: CPU faults as structured exceptions (access violations with their read/write/execute
//! information, divide by zero, breakpoint, illegal instruction), and the vectored handlers. The output is the same
//! on Windows and DerpOS. `sehunhandled` checks what only DerpOS promises.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::seh::{CODE, COUNT, LOG, MODE, PARAMETERS, Pointers, WHERE, seh_try};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: extern "system" fn(*const Pointers) -> i32) -> *mut c_void;
    fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    fn AddVectoredContinueHandler(first: u32, handler: extern "system" fn(*const Pointers) -> i32) -> *mut c_void;
    fn RemoveVectoredContinueHandler(handle: *mut c_void) -> u32;
    fn RaiseException(code: u32, flags: u32, count: u32, arguments: *const usize);
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protection: u32) -> *mut c_void;
    fn SetUnhandledExceptionFilter(filter: usize) -> usize;
}

const ACCESS_VIOLATION: u32 = 0xC000_0005;
const RAX: usize = 0x78 / 8;
static TARGET: AtomicU32 = AtomicU32::new(0);

extern "system" fn write_null() {
    unsafe { std::ptr::write_volatile(0x10 as *mut u32, 1) };
}

extern "system" fn read_null() {
    let _ = unsafe { std::ptr::read_volatile(0x10 as *const u32) };
}

extern "system" fn jump_null() {
    let function: extern "system" fn() = unsafe { std::mem::transmute(0x10usize) };
    function();
}

extern "system" fn divide() {
    unsafe { std::arch::asm!("xor ecx, ecx", "div ecx", inout("eax") 1u32 => _, out("ecx") _, inout("edx") 0u32 => _) };
}

extern "system" fn breakpoint() {
    unsafe { std::arch::asm!("int3") };
}

extern "system" fn illegal() {
    unsafe { std::arch::asm!("ud2") };
}

/// Runs `f` under the frame handler of `seh_try` (it handles everything) and says what the filter saw.
fn caught(name: &str, f: extern "system" fn()) {
    CODE.store(0, Ordering::SeqCst);
    let result = unsafe { seh_try(f) };
    let (record_at, rip) = (WHERE[0].load(Ordering::SeqCst), WHERE[1].load(Ordering::SeqCst));
    println!(
        "{name}: {result} code {:x} parameters {} {:x?} record at rip {} (offset {})",
        CODE.load(Ordering::SeqCst),
        COUNT.load(Ordering::SeqCst),
        [PARAMETERS[0].load(Ordering::SeqCst), PARAMETERS[1].load(Ordering::SeqCst)],
        record_at == rip,
        record_at.wrapping_sub(rip) as i64,
    );
}

static CELL: AtomicU32 = AtomicU32::new(0);

/// A write through rax that fails with rax 0x10: the vectored handler gives rax a real address and goes on.
extern "system" fn write_through_rax() {
    unsafe { std::arch::asm!("mov dword ptr [rax], 7", inout("rax") 0x10usize => _) };
}

extern "system" fn repair(pointers: *const Pointers) -> i32 {
    let (record, context) = unsafe { (&*(*pointers).record, &mut *(*pointers).context) };
    if record.code != ACCESS_VIOLATION {
        return 0;
    }
    context.0[RAX] = CELL.as_ptr() as u64;
    -1
}

extern "system" fn note_a(_: *const Pointers) -> i32 {
    note(1)
}
extern "system" fn note_b(_: *const Pointers) -> i32 {
    note(2)
}
extern "system" fn note_c(_: *const Pointers) -> i32 {
    note(3)
}

/// Only the exception of this test counts: other handlers (the runtime's) may see others.
fn note(id: u64) -> i32 {
    if CODE_SEEN.load(Ordering::SeqCst) == TARGET.load(Ordering::SeqCst) {
        LOG.store(LOG.load(Ordering::SeqCst) * 10 + id, Ordering::SeqCst);
    }
    0
}

static CODE_SEEN: AtomicU32 = AtomicU32::new(0);
static CONTINUED: AtomicU64 = AtomicU64::new(0);

extern "system" fn count_continue(_: *const Pointers) -> i32 {
    CONTINUED.fetch_add(1, Ordering::SeqCst);
    0
}

extern "system" fn raise_target() {
    unsafe { RaiseException(0xE000_0010, 0, 0, std::ptr::null()) };
}

extern "system" fn raise_continuable() {
    unsafe { RaiseException(0xE000_0011, 0, 0, std::ptr::null()) };
}

fn vectored() {
    MODE.store(0, Ordering::SeqCst);
    let handle = unsafe { AddVectoredExceptionHandler(1, repair) };
    CELL.store(0, Ordering::SeqCst);
    write_through_rax();
    println!("vectored repair: cell {} handle {}", CELL.load(Ordering::SeqCst), !handle.is_null());
    println!("remove: {} again {}", unsafe { RemoveVectoredExceptionHandler(handle) }, unsafe {
        RemoveVectoredExceptionHandler(handle)
    });
    // the order: first goes before everything, the others in the order they came
    TARGET.store(0xE000_0010, Ordering::SeqCst);
    CODE_SEEN.store(0xE000_0010, Ordering::SeqCst);
    LOG.store(0, Ordering::SeqCst);
    let (a, b, c) = unsafe {
        (
            AddVectoredExceptionHandler(0, note_a),
            AddVectoredExceptionHandler(1, note_b),
            AddVectoredExceptionHandler(0, note_c),
        )
    };
    unsafe { seh_try(raise_target) };
    println!("order: {}", LOG.load(Ordering::SeqCst));
    println!("removed: {}", unsafe { RemoveVectoredExceptionHandler(b) });
    LOG.store(0, Ordering::SeqCst);
    unsafe { seh_try(raise_target) };
    println!("order after removing the first: {}", LOG.load(Ordering::SeqCst));
    unsafe {
        RemoveVectoredExceptionHandler(a);
        RemoveVectoredExceptionHandler(c);
    }
    println!("remove nothing: {}", unsafe { RemoveVectoredExceptionHandler(std::ptr::null_mut()) });
    // continue handlers run when execution goes on, not when a frame handler unwinds
    let handle = unsafe { AddVectoredContinueHandler(0, count_continue) };
    MODE.store(1, Ordering::SeqCst);
    unsafe { seh_try(raise_continuable) };
    let after_continue = CONTINUED.load(Ordering::SeqCst);
    MODE.store(0, Ordering::SeqCst);
    unsafe { seh_try(raise_target) };
    println!(
        "continue handler: after continuing {after_continue}, after unwinding {}, removed {}",
        CONTINUED.load(Ordering::SeqCst),
        unsafe { RemoveVectoredContinueHandler(handle) }
    );
}

pub fn run() {
    MODE.store(0, Ordering::SeqCst);
    caught("write null", write_null);
    caught("read null", read_null);
    caught("jump null", jump_null);
    caught("divide by zero", divide);
    caught("breakpoint", breakpoint);
    caught("illegal instruction", illegal);
    vectored();
    println!("sehfault: done");
}

#[inline(never)]
#[allow(unconditional_recursion)]
fn recurse(depth: u64) -> u64 {
    let mut filler = [0u8; 512];
    filler[(depth % 512) as usize] = depth as u8;
    let below = recurse(std::hint::black_box(depth + 1));
    below + u64::from(std::hint::black_box(filler)[3])
}

pub(crate) extern "system" fn overflow() {
    std::hint::black_box(recurse(0));
}

/// `hello-winstd sehunhandled`: a fault nobody handles ends the program as before (DerpOS: exit code 139).
pub fn unhandled() {
    println!("sehunhandled: dividing");
    divide();
    println!("sehunhandled: still here");
}

extern "system" fn top_filter(pointers: *const Pointers) -> i32 {
    let record = unsafe { &*(*pointers).record };
    println!("top filter: code {:x}", record.code);
    1
}

/// `hello-winstd sehbroken`: a fault on a stack that ends right above: the search for a handler runs out of it.
pub fn broken() {
    println!("sehbroken: illegal instruction");
    let size = 0x1_0000;
    let stack = unsafe { VirtualAlloc(std::ptr::null_mut(), size, 0x3000, 4) };
    unsafe { std::arch::asm!("mov rsp, {}", "ud2", in(reg) stack as usize + size - 16) };
    println!("sehbroken: still here");
}

/// `hello-winstd sehfilter`: the unhandled exception filter of the program sees the fault.
pub fn filter() {
    unsafe { SetUnhandledExceptionFilter(top_filter as *const () as usize) };
    println!("sehfilter: dividing");
    divide();
    println!("sehfilter: still here");
}
