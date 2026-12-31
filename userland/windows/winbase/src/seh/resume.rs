//! Going on with the registers of a context, and the frame of a catch block (`STATUS_UNWIND_CONSOLIDATE`): the
//! unwinder has reached the frame that handles the exception, but the catch block runs before the frames below it are
//! given up, because the exception object lies there. It is called on the stack below; a walk that comes from it goes
//! on in the frame that catches, as through `RcConsolidateFrames` on Windows.

use core::arch::{global_asm, naked_asm};
use core::mem::offset_of;

use super::context::Context;
use super::dispatch::{Record, STATUS_UNWIND_CONSOLIDATE};
use super::thread::{self, State};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Closes the last pages of the stack again after an overflow; 0 if the thread still uses them.
    fn _resetstkoflw() -> i32;
}

/// Where `seh_consolidate` keeps its two arguments, from its stack pointer.
const AT_CONTEXT: u64 = 0x20;
const AT_RECORD: u64 = 0x28;

global_asm!(
    ".text",
    // seh_consolidate(context, record): calls information[0](record), goes on at the address it returns
    ".globl seh_consolidate",
    ".globl seh_consolidate_end",
    ".seh_proc seh_consolidate",
    "seh_consolidate:",
    "sub rsp, 0x38",
    ".seh_stackalloc 0x38",
    ".seh_endprologue",
    "mov [rsp + 0x20], rcx",
    "mov [rsp + 0x28], rdx",
    "mov rax, [rdx + 0x20]",
    "mov rcx, rdx",
    "call rax",
    "mov rcx, [rsp + 0x20]",
    "mov [rcx + 0xF8], rax",
    "xor edx, edx",
    "call {restore}",
    "int3",
    "seh_consolidate_end:",
    ".seh_endproc",
    restore = sym RtlRestoreContext,
);

unsafe extern "C" {
    fn seh_consolidate();
    static seh_consolidate_end: u8;
}

/// If `pc` lies in `seh_consolidate`: the registers of the frame that catches, and the record of the unwind.
pub fn consolidated(pc: u64, rsp: u64) -> Option<(Context, *mut Record)> {
    let range = seh_consolidate as *const () as u64..(&raw const seh_consolidate_end) as u64;
    range.contains(&pc).then(|| unsafe {
        let context = ((rsp + AT_CONTEXT) as *const *const Context).read();
        (context.read(), ((rsp + AT_RECORD) as *const *mut Record).read())
    })
}

/// RtlRestoreContext(context, record): continues with the registers of the context; does not return. The floating
/// point state is only loaded if the context says it has it. rflags goes through `popfq`, which in user mode only
/// changes the flags a program may change; the stack is the context's, with the return address below its rsp.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlRestoreContext(_context: *const Context, _record: *const u8) {
    naked_asm!(
        // the program goes on: the fault that was handled is not the one a later stop is about
        "mov rax, gs:[0x30]",
        "mov qword ptr [rax + {fault}], 0",
        "test rdx, rdx",
        "jz 3f",
        "cmp dword ptr [rdx], {consolidate}",
        "jne 3f",
        "cmp dword ptr [rdx + 0x18], 0",
        "jne {call}",
        "3:",
        // debug registers and extended state come from behind the CONTEXT
        "test dword ptr [rcx + 0x30], 0x50",
        "jz 6f",
        "push rcx",
        "push rdx",
        "sub rsp, 0x28",
        "call {extra}",
        "add rsp, 0x28",
        "pop rdx",
        "pop rcx",
        "6:",
        "test dword ptr [rcx + 0x30], 8",
        "jz 2f",
        "fxrstor64 [rcx + 0x100]",
        "ldmxcsr dword ptr [rcx + 0x34]",
        "2:",
        // RF (go on past an execution breakpoint) only `iretq` can set
        "test dword ptr [rcx + 0x44], 0x10000",
        "jnz 7f",
        "mov rbx, [rcx + 0x90]",
        "mov rbp, [rcx + 0xA0]",
        "mov rsi, [rcx + 0xA8]",
        "mov rdi, [rcx + 0xB0]",
        "mov r8, [rcx + 0xB8]",
        "mov r10, [rcx + 0xC8]",
        "mov r11, [rcx + 0xD0]",
        "mov r12, [rcx + 0xD8]",
        "mov r13, [rcx + 0xE0]",
        "mov r14, [rcx + 0xE8]",
        "mov r15, [rcx + 0xF0]",
        "mov rdx, gs:[0x30]",
        "mov r9, [rdx + {overflowed}]", // r9 gets its value below
        "mov rax, [rcx + 0x98]",
        "sub rax, 16",
        "mov rdx, [rcx + 0xF8]",
        "mov [rax + 8], rdx",
        "mov edx, [rcx + 0x44]",
        "or edx, 2",
        "mov [rax], rdx",
        "mov rsp, rax",
        "test r9, r9",
        "mov r9, [rcx + 0xC0]",
        "jnz 4f",
        "mov rax, [rcx + 0x78]",
        "mov rdx, [rcx + 0x88]",
        "mov rcx, [rcx + 0x80]",
        "popfq",
        "ret",
        // the stack overflowed: now that it is unwound, its last pages are closed again. The context may lie in them,
        // so the registers a call may change wait on the stack.
        "4:",
        "push qword ptr [rcx + 0x78]",
        "push qword ptr [rcx + 0x80]",
        "push qword ptr [rcx + 0x88]",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "call {reset}",
        "test eax, eax",
        "jz 5f",
        "mov rax, gs:[0x30]",
        "mov qword ptr [rax + {overflowed}], 0",
        "5:",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "popfq",
        "ret",
        "7:",
        "mov eax, ss",
        "push rax",
        "push qword ptr [rcx + 0x98]",
        "mov eax, [rcx + 0x44]",
        "or eax, 2",
        "push rax",
        "mov eax, cs",
        "push rax",
        "push qword ptr [rcx + 0xF8]",
        "mov rax, [rcx + 0x78]",
        "mov rdx, [rcx + 0x88]",
        "mov rbx, [rcx + 0x90]",
        "mov rbp, [rcx + 0xA0]",
        "mov rsi, [rcx + 0xA8]",
        "mov rdi, [rcx + 0xB0]",
        "mov r8, [rcx + 0xB8]",
        "mov r9, [rcx + 0xC0]",
        "mov r10, [rcx + 0xC8]",
        "mov r11, [rcx + 0xD0]",
        "mov r12, [rcx + 0xD8]",
        "mov r13, [rcx + 0xE0]",
        "mov r14, [rcx + 0xE8]",
        "mov r15, [rcx + 0xF0]",
        "mov rcx, [rcx + 0x80]",
        "iretq",
        extra = sym crate::xstate::restore_extra,
        consolidate = const STATUS_UNWIND_CONSOLIDATE,
        call = sym seh_consolidate,
        overflowed = const thread::AT + offset_of!(State, overflowed),
        reset = sym _resetstkoflw,
        fault = const thread::AT + offset_of!(State, fault),
    )
}
