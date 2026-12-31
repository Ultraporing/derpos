//! MSR reads and writes that may be refused. A processor (or hypervisor) that does not have a register raises #GP;
//! `recover` turns that of these two routines into an answer, so that probing never stops the machine.

use super::Frame;
use core::arch::naked_asm;

/// 0 in rax and the value in `*value`; `recover` makes it 1.
#[unsafe(naked)]
extern "sysv64" fn guarded_rdmsr(_msr: u32, _value: *mut u64) -> u32 {
    naked_asm!("mov ecx, edi", "rdmsr", "shl rdx, 32", "or rax, rdx", "mov [rsi], rax", "xor eax, eax", "ret",)
}
/// The bytes before `rdmsr`, and from it to the `ret`.
const READ_BEFORE: u64 = 2;
const READ_SKIP: u64 = 14;

/// WRMSR of a value that the processor may refuse; 0 in rax.
#[unsafe(naked)]
extern "sysv64" fn guarded_wrmsr(_low: u32, _high: u32, _msr: u32) -> u32 {
    naked_asm!("mov ecx, edx", "mov eax, edi", "mov edx, esi", "wrmsr", "xor eax, eax", "ret")
}
/// The bytes before and of `wrmsr` in `guarded_wrmsr`, and of the `xor` behind it.
const WRITE_BEFORE: u64 = 6;
const WRITE_SKIP: u64 = 4;

/// The register's value; None if the processor has none.
pub fn read(msr: u32) -> Option<u64> {
    let mut value = 0;
    (guarded_rdmsr(msr, &mut value) == 0).then_some(value)
}

/// False if the processor refused the register or the value, and nothing happened.
pub fn write(msr: u32, value: u64) -> bool {
    guarded_wrmsr(value as u32, (value >> 32) as u32, msr) == 0
}

/// A #GP of kernel mode: was it one of the two above? Then it returns that it failed.
pub fn recover(frame: &mut Frame) -> bool {
    let skip = if frame.rip == guarded_rdmsr as *const () as u64 + READ_BEFORE {
        READ_SKIP
    } else if frame.rip == guarded_wrmsr as *const () as u64 + WRITE_BEFORE {
        WRITE_SKIP
    } else {
        return false;
    };
    frame.rip += skip;
    frame.saved[14] = 1;
    frame.error = 0;
    true
}

/// For `selftest`: a refused read and a refused write come back. Of the x2APIC's registers, the id (0x802) is read
/// only and the end of interrupt (0x80B) write only; without x2APIC neither is there.
pub fn selftest() -> bool {
    !write(0x802, 0) && read(0x80B).is_none() && read(0x1B).is_some()
}
