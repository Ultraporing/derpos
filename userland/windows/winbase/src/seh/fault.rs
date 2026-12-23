//! CPU faults as exceptions. The kernel builds an EXCEPTION_RECORD and a CONTEXT on the stack of the thread that
//! faulted and enters `KiUserExceptionDispatcher` with pointers to them, as Windows' kernel does with ntdll's. From
//! there it is the same as `RaiseException`: vectored handlers, frame handlers, the unhandled exception filter. If
//! nobody handles it, the kernel is asked to end the program the way it does for a fault nobody can handle.

use core::arch::{global_asm, naked_asm};

use super::context::Context;
use super::dispatch::Record;
use super::resume::RtlRestoreContext;
use super::thread::state;
use super::{find_handler, unhandled, vectored};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS' own: prints what the kernel noted about the fault (after the record) and ends the program with 139.
    fn DerpFaultStopped(details: *const u64) -> !;
}

const STACK_OVERFLOW: u32 = 0xC000_00FD;
/// The vectors of the CPU for exceptions of the x87 and the SSE unit.
const X87_FAULT: u64 = 16;
const SSE_FAULT: u64 = 19;

/// The kernel puts the fault's details behind the record: vector, error code, rip and the address that was accessed.
pub fn stopped(record: *mut Record) -> ! {
    unsafe { DerpFaultStopped(record.add(1).cast()) }
}

// Entry with rcx = record, rdx = context, rsp at a call's entry (8 mod 16), 32 bytes of shadow space. The kernel did
// not save the floating point state; it is still the program's, so it goes into the context first. The x87 unit would
// report its exception again at the next instruction, in the handler: `fnclex` forgets it here.
global_asm!(
    ".text",
    ".globl seh_fault_entry",
    ".globl seh_fault_entry_end",
    ".seh_proc seh_fault_entry",
    "seh_fault_entry:",
    "sub rsp, 0x28",
    ".seh_stackalloc 0x28",
    ".seh_endprologue",
    "fxsave64 [rdx + 0x100]",
    "fnclex",
    "stmxcsr dword ptr [rdx + 0x34]",
    "mov dword ptr [rdx + 0x30], 0x10000F",
    "call {next}",
    "int3",
    "seh_fault_entry_end:",
    ".seh_endproc",
    next = sym dispatch_fault,
);

unsafe extern "C" {
    fn seh_fault_entry();
    static seh_fault_entry_end: u8;
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn KiUserExceptionDispatcher(_record: *mut Record, _context: *mut Context) {
    naked_asm!("jmp {entry}", entry = sym seh_fault_entry)
}

/// Where the CONTEXT of the fault lies from the stack pointer of `seh_fault_entry` behind its prolog: its own 0x28
/// bytes, the return address (none) and 32 bytes of shadow space.
const CONTEXT_FROM_RSP: u64 = 0x28 + 0x28;

/// The registers the program had when it faulted, if `pc` lies in the dispatcher: the unwinder goes on from there,
/// as it does through KiUserExceptionDispatcher on Windows.
pub fn faulting_context(pc: u64, rsp: u64) -> Option<Context> {
    let range = seh_fault_entry as *const () as u64..(&raw const seh_fault_entry_end) as u64;
    range.contains(&pc).then(|| unsafe { ((rsp + CONTEXT_FROM_RSP) as *const Context).read() })
}

/// The code of a floating point exception, from the exceptions that happened and are not masked (the bits are the same
/// in both units), in the order Windows looks at them. It calls a denormal operand invalid.
fn floating_point_code(happened: u32) -> u32 {
    const INVALID: u32 = 0xC000_0090;
    match happened.trailing_zeros() {
        0 | 1 => INVALID,
        2 => 0xC000_008E, // divide by zero
        3 => 0xC000_0091, // overflow
        4 => 0xC000_0093, // underflow
        5 => 0xC000_008F, // inexact
        _ => INVALID,
    }
}

/// Which of the units' exceptions it was only shows in their status, which the kernel leaves to this side.
fn name_floating_point(record: &mut Record, context: &Context) {
    let vector = unsafe { (&raw mut *record).add(1).cast::<u64>().read() };
    let (control, status) = (context.0[0x100 / 8] as u32 & 0xFFFF, context.0[0x100 / 8] as u32 >> 16);
    let mxcsr = (context.0[0x30 / 8] >> 32) as u32;
    match vector {
        X87_FAULT => {
            record.code = floating_point_code(status & !control & 0x3F);
            (record.count, record.information[0]) = (1, 0);
        }
        SSE_FAULT => {
            record.code = floating_point_code(mxcsr & !(mxcsr >> 7) & 0x3F);
            (record.count, record.information[0], record.information[1]) = (2, 0, u64::from(mxcsr));
        }
        _ => {}
    }
}

extern "system" fn dispatch_fault(record: *mut Record, context: *mut Context) -> ! {
    let state = state();
    unsafe {
        // the walk itself hit memory that is not there: the stack or the tables are damaged, no handler can be found
        if (*state).walking != 0 {
            stopped(if (*state).fault.is_null() { record } else { (*state).fault });
        }
        (*state).fault = record;
        name_floating_point(&mut *record, &*context);
        if (*record).code == STACK_OVERFLOW {
            (*state).overflowed = 1;
        }
    }
    if find_handler(record, context) {
        vectored::run_continue(record, context);
        unsafe { RtlRestoreContext(context, record.cast()) };
    }
    unhandled(record, context, true)
}
