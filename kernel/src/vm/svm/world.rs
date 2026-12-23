//! What surrounds VMRUN: the general registers, and the vector and debug registers that the hardware does not swap.

use crate::cpu;
use core::arch::{asm, global_asm};

/// The registers that the VMCB does not hold, in the order `svm_enter` uses.
#[derive(Default)]
#[repr(C)]
pub struct Registers {
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8_to_r15: [u64; 8],
}

// rdi: guest VMCB, rsi: page for the host's extra state, rdx: Registers
global_asm!(
    ".global svm_enter",
    "svm_enter:",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdx",
    "push rsi",
    "push rdi",
    "mov rax, rdx",
    "mov rbx, [rax]",
    "mov rcx, [rax + 8]",
    "mov rdx, [rax + 16]",
    "mov rsi, [rax + 24]",
    "mov rdi, [rax + 32]",
    "mov rbp, [rax + 40]",
    "mov r8, [rax + 48]",
    "mov r9, [rax + 56]",
    "mov r10, [rax + 64]",
    "mov r11, [rax + 72]",
    "mov r12, [rax + 80]",
    "mov r13, [rax + 88]",
    "mov r14, [rax + 96]",
    "mov r15, [rax + 104]",
    "mov rax, [rsp + 8]",
    "vmsave rax",
    "mov rax, [rsp]",
    "vmload rax",
    "vmrun rax",
    "vmsave rax",
    "mov rax, [rsp + 8]",
    "vmload rax",
    "mov rax, [rsp + 16]",
    "mov [rax], rbx",
    "mov [rax + 8], rcx",
    "mov [rax + 16], rdx",
    "mov [rax + 24], rsi",
    "mov [rax + 32], rdi",
    "mov [rax + 40], rbp",
    "mov [rax + 48], r8",
    "mov [rax + 56], r9",
    "mov [rax + 64], r10",
    "mov [rax + 72], r11",
    "mov [rax + 80], r12",
    "mov [rax + 88], r13",
    "mov [rax + 96], r14",
    "mov [rax + 104], r15",
    "add rsp, 24",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "ret",
);

unsafe extern "sysv64" {
    pub(super) fn svm_enter(vmcb: u64, host: u64, registers: *mut Registers);
}

/// Loads XCR0 with `mask` if the host uses XSAVE. `mask` has x87 and only components of the host's mask.
pub(super) fn set_xcr0(mask: u64) {
    if cpu::xsave_mask() != 0 {
        // SAFETY: CR4.OSXSAVE is on when the host has a mask, and the value is a valid subset of it (checked at
        // XSETBV), so the instruction cannot fault. No vector instruction runs while the guest's value is loaded.
        unsafe { asm!("xsetbv", in("ecx") 0, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack)) }
    }
}

/// Saves the vector registers into `save` and loads those in `load` (both XSAVE areas of `cpu::xsave_size` bytes,
/// 64-byte aligned, or FXSAVE areas). Interrupts must be off.
pub(super) fn vector_swap(save: u64, load: u64) {
    let mask = cpu::xsave_mask();
    // SAFETY: both addresses are page aligned blocks of at least the XSAVE size; the load area was written by the same
    // instruction (or initialised with an empty header), so XRSTOR cannot fault on reserved bits.
    unsafe {
        if mask != 0 {
            let (lo, hi) = (mask as u32, (mask >> 32) as u32);
            asm!("xsave64 [{}]", in(reg) save, in("eax") lo, in("edx") hi, options(nostack));
            forget_x87_pointers(save);
            asm!("xrstor64 [{}]", in(reg) load, in("eax") lo, in("edx") hi, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) save, options(nostack));
            forget_x87_pointers(save);
            asm!("fxrstor64 [{}]", in(reg) load, options(nostack));
        }
    }
}

/// AMD processors restore the last x87 instruction and data address only while an exception is pending: without
/// this, the other side would read the addresses of the one before. `scratch` is any readable memory.
///
/// # Safety
/// `scratch` points to 4 readable bytes, and the x87 state is saved (it is changed).
unsafe fn forget_x87_pointers(scratch: u64) {
    // SAFETY: the caller's promise; the state is loaded anew right after.
    unsafe { asm!("fnclex", "emms", "fild dword ptr [{}]", in(reg) scratch, options(nostack, readonly)) }
}

/// Exchanges DR0-DR3 with `other`. Interrupts must be off.
pub(super) fn debug_swap(other: &mut [u64; 4]) {
    macro_rules! swap {
        ($register:literal, $value:expr) => {
            // SAFETY: a move to or from a debug address register in ring 0; a breakpoint acts only as DR7 enables it,
            // and the values are the ones the CPU held before.
            unsafe {
                let old: u64;
                asm!(concat!("mov {}, ", $register), out(reg) old, options(nostack, preserves_flags));
                asm!(concat!("mov ", $register, ", {}"), in(reg) $value, options(nostack, preserves_flags));
                $value = old;
            }
        };
    }
    swap!("dr0", other[0]);
    swap!("dr1", other[1]);
    swap!("dr2", other[2]);
    swap!("dr3", other[3]);
}
