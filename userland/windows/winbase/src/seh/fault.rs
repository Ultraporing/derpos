//! CPU faults as exceptions. The kernel builds an EXCEPTION_RECORD and a CONTEXT on the stack of the thread that
//! faulted and enters `KiUserExceptionDispatcher` with pointers to them, as Windows' kernel does with ntdll's. From
//! there it is the same as `RaiseException`: vectored handlers, frame handlers, the unhandled exception filter. If
//! nobody handles it, the kernel is asked to end the program the way it does for a fault nobody can handle.

use core::arch::naked_asm;

use super::context::{Context, RtlRestoreContext};
use super::dispatch::Record;
use super::{find_handler, unhandled, vectored};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS' own: prints what the kernel noted about the fault (after the record) and ends the program with 139.
    fn DerpFaultStopped(details: *const u64) -> !;
}

/// The kernel puts the fault's details behind the record: vector, error code, rip and the address that was accessed.
pub fn stopped(record: *mut Record) -> ! {
    unsafe { DerpFaultStopped(record.add(1).cast()) }
}

/// Entry with rcx = record, rdx = context, rsp at a call's entry (8 mod 16), 32 bytes of shadow space. The kernel did
/// not save the floating point registers; they are still the program's, so they go into the context first.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn KiUserExceptionDispatcher(_record: *mut Record, _context: *mut Context) {
    naked_asm!(
        "movups [rdx + 0x1A0], xmm0",
        "movups [rdx + 0x1B0], xmm1",
        "movups [rdx + 0x1C0], xmm2",
        "movups [rdx + 0x1D0], xmm3",
        "movups [rdx + 0x1E0], xmm4",
        "movups [rdx + 0x1F0], xmm5",
        "movups [rdx + 0x200], xmm6",
        "movups [rdx + 0x210], xmm7",
        "movups [rdx + 0x220], xmm8",
        "movups [rdx + 0x230], xmm9",
        "movups [rdx + 0x240], xmm10",
        "movups [rdx + 0x250], xmm11",
        "movups [rdx + 0x260], xmm12",
        "movups [rdx + 0x270], xmm13",
        "movups [rdx + 0x280], xmm14",
        "movups [rdx + 0x290], xmm15",
        "stmxcsr dword ptr [rdx + 0x34]",
        "mov dword ptr [rdx + 0x30], 0x10000F",
        "sub rsp, 0x28",
        "call {next}",
        "int3",
        ".globl ki_user_exception_end",
        "ki_user_exception_end:",
        next = sym dispatch_fault,
    )
}

unsafe extern "C" {
    static ki_user_exception_end: u8;
}

/// Where the CONTEXT of the fault lies from the stack pointer a walk has after leaving `dispatch_fault`: its frame
/// (0x28 bytes and the return address), then the dispatcher's own shadow space, with the context behind it.
const CONTEXT_FROM_RSP: u64 = 0x28 + 0x28;

/// The registers the program had when it faulted, if `pc` lies in the dispatcher: the unwinder goes on from there,
/// as it does through KiUserExceptionDispatcher on Windows.
pub fn faulting_context(pc: u64, rsp: u64) -> Option<Context> {
    let start = KiUserExceptionDispatcher as usize as u64;
    let end = (&raw const ki_user_exception_end) as u64;
    (start <= pc && pc < end)
        .then(|| unsafe { core::ptr::read((rsp.wrapping_add(CONTEXT_FROM_RSP)) as *const Context) })
}

extern "system" fn dispatch_fault(record: *mut Record, context: *mut Context) -> ! {
    if find_handler(record, context) {
        vectored::run_continue(record, context);
        unsafe { RtlRestoreContext(context, record.cast()) };
    }
    unhandled(record, context, true)
}
