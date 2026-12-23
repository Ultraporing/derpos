//! Fibers: stacks a program switches between by itself, without the kernel. A fiber keeps the registers that a
//! function must preserve and its stack; the thread environment block names the running one (offset 0x20, which is
//! what the compiler's `GetCurrentFiber` reads) and the bounds of its stack. Fiber local storage stays the thread's.

use core::arch::{asm, naked_asm};
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VirtualAlloc(address: usize, size: usize, kind: u32, protection: u32) -> usize;
    fn VirtualFree(address: usize, size: usize, kind: u32) -> i32;
    fn ExitThread(code: u32) -> !;
    fn SetLastError(code: u32);
}

const DEFAULT_STACK: usize = 1 << 20;
const STACK_LIMIT: usize = 64 << 20;
const PAGE: usize = 4096;
const COMMIT_AND_RESERVE: u32 = 0x3000;
const READ_WRITE: u32 = 4;
const RELEASE: u32 = 0x8000;

/// A fiber. The program knows it by the address; the parameter comes first, as `GetFiberData` reads it.
#[repr(C, align(16))]
struct Fiber {
    parameter: usize,
    rsp: usize,
    stack_base: usize,
    stack_limit: usize,
    start: usize,
    block: usize, // what to free: the whole allocation, 0 for the thread's own stack
}

const STACK_BASE: usize = 0x08;
const STACK_LIMIT_FIELD: usize = 0x10;
const FIBER_DATA: usize = 0x20;

unsafe fn teb(offset: usize) -> usize {
    let value;
    // SAFETY: the offsets lie in the thread environment block
    unsafe { asm!("mov {}, gs:[{}]", out(reg) value, in(reg) offset, options(nostack, readonly)) };
    value
}

unsafe fn set_teb(offset: usize, value: usize) {
    // SAFETY: as above
    unsafe { asm!("mov gs:[{}], {}", in(reg) offset, in(reg) value, options(nostack)) };
}

/// Saves the registers a function must preserve on this stack, keeps the stack pointer in `*save` and goes on with
/// the stack `rsp`.
#[unsafe(naked)]
unsafe extern "win64" fn switch_stacks(save: *mut usize, rsp: usize) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push rdi",
        "push rsi",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 168",
        "movaps [rsp + 0], xmm6",
        "movaps [rsp + 16], xmm7",
        "movaps [rsp + 32], xmm8",
        "movaps [rsp + 48], xmm9",
        "movaps [rsp + 64], xmm10",
        "movaps [rsp + 80], xmm11",
        "movaps [rsp + 96], xmm12",
        "movaps [rsp + 112], xmm13",
        "movaps [rsp + 128], xmm14",
        "movaps [rsp + 144], xmm15",
        "stmxcsr [rsp + 160]",
        "fnstcw [rsp + 164]",
        "mov [rcx], rsp",
        "mov rsp, rdx",
        "movaps xmm6, [rsp + 0]",
        "movaps xmm7, [rsp + 16]",
        "movaps xmm8, [rsp + 32]",
        "movaps xmm9, [rsp + 48]",
        "movaps xmm10, [rsp + 64]",
        "movaps xmm11, [rsp + 80]",
        "movaps xmm12, [rsp + 96]",
        "movaps xmm13, [rsp + 112]",
        "movaps xmm14, [rsp + 128]",
        "movaps xmm15, [rsp + 144]",
        "ldmxcsr [rsp + 160]",
        "fldcw [rsp + 164]",
        "add rsp, 168",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rsi",
        "pop rdi",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Where a new fiber begins: `switch_stacks` returns here with a stack that is not yet aligned for a call.
#[unsafe(naked)]
unsafe extern "win64" fn begin() {
    naked_asm!("and rsp, -16", "sub rsp, 32", "mov qword ptr [rsp], 0", "call {run}", "ud2", run = sym run_fiber)
}

/// The fiber function gets the parameter.
extern "win64" fn run_fiber() -> ! {
    // SAFETY: `switch_to` set the running fiber before it came here
    unsafe {
        let fiber = &*(teb(FIBER_DATA) as *const Fiber);
        let start: extern "system" fn(usize) = core::mem::transmute(fiber.start);
        start(fiber.parameter);
        // a fiber function that returns ends its thread
        ExitThread(1)
    }
}

unsafe fn new_block(stack: usize) -> usize {
    // the fiber lies at the low end of the allocation, its stack above it
    unsafe { VirtualAlloc(0, stack + PAGE, COMMIT_AND_RESERVE, READ_WRITE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateFiber(size: usize, start: usize, parameter: usize) -> *mut c_void {
    unsafe { CreateFiberEx(0, size, 0, start, parameter) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateFiberEx(
    commit: usize,
    reserve: usize,
    _flags: u32,
    start: usize,
    parameter: usize,
) -> *mut c_void {
    let size = reserve.max(commit).max(DEFAULT_STACK);
    if size > STACK_LIMIT || start == 0 {
        unsafe { SetLastError(if start == 0 { 87 } else { 8 }) };
        return core::ptr::null_mut();
    }
    let size = size.div_ceil(PAGE) * PAGE;
    let block = unsafe { new_block(size) };
    if block == 0 {
        return core::ptr::null_mut();
    }
    let base = block + PAGE + size;
    // SAFETY: the stack was just allocated; it holds what `switch_stacks` takes off, then `begin`'s address
    unsafe {
        // below `begin`'s address lie 8 registers and 168 bytes: the stack pointer there is a multiple of 16
        let top = base - 56;
        (top as *mut usize).write(begin as unsafe extern "win64" fn() as usize);
        let rsp = top - 8 * 8 - 168;
        core::ptr::write_bytes(rsp as *mut u8, 0, 168 + 8 * 8);
        ((rsp + 160) as *mut u32).write(0x1F80);
        ((rsp + 164) as *mut u16).write(0x027F);
        let fiber = block as *mut Fiber;
        fiber.write(Fiber { parameter, rsp, stack_base: base, stack_limit: block + PAGE, start, block });
        fiber.cast()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ConvertThreadToFiber(parameter: usize) -> *mut c_void {
    unsafe { ConvertThreadToFiberEx(parameter, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ConvertThreadToFiberEx(parameter: usize, _flags: u32) -> *mut c_void {
    unsafe {
        if teb(FIBER_DATA) != 0 {
            SetLastError(1280); // ERROR_ALREADY_FIBER
            return core::ptr::null_mut();
        }
        let block = VirtualAlloc(0, PAGE, COMMIT_AND_RESERVE, READ_WRITE);
        if block == 0 {
            return core::ptr::null_mut();
        }
        let fiber = block as *mut Fiber;
        let (stack_base, stack_limit) = (teb(STACK_BASE), teb(STACK_LIMIT_FIELD));
        fiber.write(Fiber { parameter, rsp: 0, stack_base, stack_limit, start: 0, block: 0 });
        set_teb(FIBER_DATA, block);
        fiber.cast()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ConvertFiberToThread() -> i32 {
    unsafe {
        let fiber = teb(FIBER_DATA) as *const Fiber;
        if fiber.is_null() {
            SetLastError(1281); // ERROR_ALREADY_THREAD
            return 0;
        }
        set_teb(FIBER_DATA, 0);
        // a fiber made by CreateFiber that is running keeps its memory: its stack is the one in use
        if (*fiber).block == 0 {
            VirtualFree(fiber as usize, 0, RELEASE);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SwitchToFiber(to: *mut c_void) {
    unsafe {
        let from = teb(FIBER_DATA) as *mut Fiber;
        let to = to as *mut Fiber;
        if from.is_null() || to.is_null() || from == to {
            return;
        }
        (*from).stack_limit = teb(STACK_LIMIT_FIELD);
        set_teb(STACK_BASE, (*to).stack_base);
        set_teb(STACK_LIMIT_FIELD, (*to).stack_limit);
        set_teb(FIBER_DATA, to as usize);
        switch_stacks(&raw mut (*from).rsp, (*to).rsp);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DeleteFiber(fiber: *mut c_void) {
    unsafe {
        let fiber = fiber as *const Fiber;
        if fiber.is_null() {
            return;
        }
        // deleting the running fiber ends its thread
        if teb(FIBER_DATA) == fiber as usize {
            ExitThread(1);
        }
        let block = (*fiber).block;
        VirtualFree(if block == 0 { fiber as usize } else { block }, 0, RELEASE);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn IsThreadAFiber() -> i32 {
    unsafe { (teb(FIBER_DATA) != 0) as i32 }
}
