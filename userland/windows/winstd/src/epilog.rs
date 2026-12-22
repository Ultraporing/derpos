//! `hello-winstd sehepilog`: unwinding from every instruction of two functions, whose epilogs are the forms the x64
//! calling convention allows. The functions never run: the registers and the stack are made up.

use std::ffi::c_void;

use crate::seh::Context;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *const [u32; 3];
    #[allow(clippy::too_many_arguments)]
    fn RtlVirtualUnwind(
        kind: u32,
        base: u64,
        pc: u64,
        function: *const [u32; 3],
        context: *mut Context,
        data: *mut *mut c_void,
        frame: *mut u64,
        pointers: *mut c_void,
    ) -> *mut c_void;
}

core::arch::global_asm!(
    ".text",
    ".globl epilog_plain",
    ".seh_proc epilog_plain",
    "epilog_plain:",
    "push rbx",
    ".seh_pushreg rbx",
    "push r12",
    ".seh_pushreg r12",
    "sub rsp, 0x100",
    ".seh_stackalloc 0x100",
    ".seh_endprologue",
    "nop",
    "pop rax", // a pop in the body is no epilog
    "push rax",
    "add rsp, 0x100",
    "pop r12",
    "pop rbx",
    "ret",
    // a jump to another function ends an epilog, too
    "add rsp, 0x100",
    "pop r12",
    "pop rbx",
    "jmp epilog_framed",
    // but not one inside the function
    "add rsp, 0x100",
    "pop r12",
    "pop rbx",
    "jmp 2f",
    "2:",
    "int3",
    ".seh_endproc",
    ".globl epilog_framed",
    ".seh_proc epilog_framed",
    "epilog_framed:",
    "push rbp",
    ".seh_pushreg rbp",
    "push rsi",
    ".seh_pushreg rsi",
    "sub rsp, 0x40",
    ".seh_stackalloc 0x40",
    "lea rbp, [rsp + 0x20]",
    ".seh_setframe rbp, 0x20",
    ".seh_endprologue",
    "nop",
    "lea rsp, [rbp + 0x20]",
    "pop rsi",
    "pop rbp",
    "ret",
    "int3",
    ".seh_endproc",
);

unsafe extern "C" {
    fn epilog_plain();
    fn epilog_framed();
}

const REGISTERS: usize = 0x78 / 8;
const RIP: usize = 0xF8 / 8;

/// Unwinds from `pc`: how far the stack pointer went up, the return address and two registers the function saved.
/// Every word of the stack holds its own number; a register that was not loaded keeps 255.
fn unwind_from(pc: u64, saved: [usize; 2]) -> [u64; 4] {
    let stack: Vec<u64> = (0..64).collect();
    let start = stack.as_ptr() as u64;
    let mut context = Context([0xFF; 0x4D0 / 8]);
    context.0[REGISTERS + 4] = start;
    if saved[1] == 5 {
        context.0[REGISTERS + 5] = start + 0x20; // the frame register
    }
    context.0[RIP] = pc;
    let (mut base, mut data, mut frame) = (0, std::ptr::null_mut(), 0);
    unsafe {
        let entry = RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut());
        RtlVirtualUnwind(0, base, pc, entry, &mut context, &mut data, &mut frame, std::ptr::null_mut());
    }
    let register = |number: usize| context.0[REGISTERS + number];
    let named = |value: u64| if value == start + 0x20 { 255 } else { value };
    [(register(4) - start) / 8, context.0[RIP], named(register(saved[0])), named(register(saved[1]))]
}

pub fn run() {
    let (plain, framed) = (epilog_plain as *const () as u64, epilog_framed as *const () as u64);
    // the instructions of both, by their lengths
    let lengths: [(&str, u64, [usize; 2], &[u64]); 2] = [
        ("plain", plain, [3, 12], &[1, 2, 7, 1, 1, 1, 7, 2, 1, 1, 7, 2, 1, 2, 7, 2, 1, 2]),
        ("framed", framed, [6, 5], &[1, 1, 4, 5, 1, 4, 1, 1, 1]),
    ];
    for (name, start, saved, instructions) in lengths {
        let mut at = 0;
        for length in instructions {
            println!("{name} +{at}: {:?}", unwind_from(start + at, saved));
            at += length;
        }
    }
    println!("sehepilog: done");
}
