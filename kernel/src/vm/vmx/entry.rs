//! VMLAUNCH and what surrounds it. A VM exit restores only part of the host's state: the limits of GDT and IDT become
//! 0xFFFF, the LDT and the data segments are emptied, and the system call MSRs, CR2 and DR6 are not touched at all.
//! All of that is saved here and put back.

use super::caps::{read, write};
use super::fields::*;
use super::guest::Guest;
use crate::cpu;
use crate::vm::hv::Registers;
use core::arch::{asm, global_asm};

// rdi: Registers, rsi: the guest's RAX. Returns 0 after a VM exit, 1 if VMLAUNCH was refused.
global_asm!(
    ".global vmx_enter",
    "vmx_enter:",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "pushfq",
    "push rsi",
    "push rdi",
    "mov eax, 0x6C14", // HOST_RSP
    "vmwrite rax, rsp",
    "mov eax, 0x6C16", // HOST_RIP
    "lea rdx, [rip + 2f]",
    "vmwrite rax, rdx",
    "mov rax, rdi",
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
    "mov rax, [rax]",
    "vmlaunch",
    "mov eax, 1", // still here: refused
    "jmp 3f",
    "2:",
    "push rax",
    "mov rax, [rsp + 8]",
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
    "pop rcx",
    "mov rax, [rsp + 8]",
    "mov [rax], rcx",
    "xor eax, eax",
    "3:",
    "add rsp, 16",
    "popfq",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "ret",
);

unsafe extern "sysv64" {
    fn vmx_enter(registers: *mut Registers, rax: *mut u64) -> u64;
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
struct Table {
    limit: u16,
    base: u64,
}

/// STAR, LSTAR, CSTAR, SFMASK and KERNEL_GS_BASE: the guest has its own, which it uses without an exit.
const SWAPPED: [u32; 5] = [0xC000_0081, 0xC000_0082, 0xC000_0083, 0xC000_0084, 0xC000_0102];
const SYSENTER: [(u32, u64); 3] = [(0x174, HOST_SYSENTER_CS), (0x175, HOST_SYSENTER_ESP), (0x176, HOST_SYSENTER_EIP)];
const FS_BASE: u32 = 0xC000_0100;
const GS_BASE: u32 = 0xC000_0101;

macro_rules! register {
    ($name:literal) => {{
        let value: u64;
        // SAFETY: reading a register in ring 0
        unsafe { asm!(concat!("mov {}, ", $name), out(reg) value, options(nostack, preserves_flags)) }
        value
    }};
}

macro_rules! set_register {
    ($name:literal, $value:expr) => {
        // SAFETY: the value is the one the register had, or the guest's, as `$value` says at the call
        unsafe { asm!(concat!("mov ", $name, ", {}"), in(reg) $value, options(nostack, preserves_flags)) }
    };
}

/// The host's state that is put back by hand.
struct Host {
    gdt: Table,
    idt: Table,
    ldt: u16,
    segments: [u16; 4], // DS, ES, FS, GS
    bases: [u64; 2],
    cr2: u64,
    dr6: u64,
    dr7: u64,
    msrs: [u64; 5],
}

/// Writes the host fields of the current VMCS and remembers what the exit will not restore.
fn save_host() -> Host {
    let (mut gdt, mut idt) = (Table::default(), Table::default());
    let (ldt, tr, cs, ss, ds, es, fs, gs): (u16, u16, u16, u16, u16, u16, u16, u16);
    // SAFETY: stores of the descriptor table and segment registers
    unsafe {
        asm!("sgdt [{}]", in(reg) &mut gdt, options(nostack, preserves_flags));
        asm!("sidt [{}]", in(reg) &mut idt, options(nostack, preserves_flags));
        asm!("sldt {0:x}", "str {1:x}", out(reg) ldt, out(reg) tr, options(nostack, preserves_flags));
        asm!("mov {0:x}, cs", "mov {1:x}, ss", out(reg) cs, out(reg) ss, options(nostack, preserves_flags));
        asm!("mov {0:x}, ds", "mov {1:x}, es", "mov {2:x}, fs", "mov {3:x}, gs",
            out(reg) ds, out(reg) es, out(reg) fs, out(reg) gs, options(nostack, preserves_flags));
    }
    let gdt_base = gdt.base;
    // the TSS descriptor is two slots of the GDT
    // SAFETY: the loaded GDT holds the descriptor the task register names
    let (low, high) = unsafe {
        let entry = (gdt_base + u64::from(tr & !7)) as *const u64;
        (entry.read(), entry.add(1).read())
    };
    let task = (low >> 16 & 0xFF_FFFF) | (low >> 56) << 24 | high << 32;
    // CS, SS, TR as loaded; the data segments null, they are reloaded after the exit
    for (field, selector) in HOST_SELECTORS.into_iter().zip([0, cs, ss, 0, 0, 0, tr]) {
        write(field, selector.into());
    }
    let bases = [cpu::rdmsr(FS_BASE), cpu::rdmsr(GS_BASE)];
    write(HOST_CR0, register!("cr0"));
    write(HOST_CR3, register!("cr3"));
    write(HOST_CR4, register!("cr4"));
    write(HOST_FS_BASE, bases[0]);
    write(HOST_GS_BASE, bases[1]);
    write(HOST_TR_BASE, task);
    write(HOST_GDTR_BASE, gdt_base);
    write(HOST_IDTR_BASE, idt.base);
    for (msr, field) in SYSENTER {
        write(field, cpu::rdmsr(msr));
    }
    write(HOST_PAT, cpu::rdmsr(0x277));
    write(HOST_EFER, cpu::rdmsr(0xC000_0080));
    Host {
        gdt,
        idt,
        ldt,
        segments: [ds, es, fs, gs],
        bases,
        cr2: register!("cr2"),
        dr6: register!("dr6"),
        dr7: register!("dr7"),
        msrs: SWAPPED.map(cpu::rdmsr),
    }
}

fn restore_host(host: &Host) {
    let [ds, es, fs, gs] = host.segments;
    // SAFETY: the tables and selectors that were loaded a moment ago, with interrupts off: they cannot fault
    unsafe {
        asm!("lgdt [{}]", in(reg) &host.gdt, options(nostack, preserves_flags));
        asm!("lidt [{}]", in(reg) &host.idt, options(nostack, preserves_flags));
        asm!("lldt {0:x}", in(reg) host.ldt, options(nostack, preserves_flags));
        asm!("mov ds, {0:x}", "mov es, {1:x}", "mov fs, {2:x}", "mov gs, {3:x}",
            in(reg) ds, in(reg) es, in(reg) fs, in(reg) gs, options(nostack, preserves_flags));
    }
    // loading FS and GS changed their bases
    cpu::wrmsr(FS_BASE, host.bases[0]);
    cpu::wrmsr(GS_BASE, host.bases[1]);
    for (msr, value) in SWAPPED.into_iter().zip(host.msrs) {
        cpu::wrmsr(msr, value);
    }
    set_register!("cr2", host.cr2);
    set_register!("dr6", host.dr6);
    set_register!("dr7", host.dr7);
}

/// Runs the current VMCS, whose control and guest fields are written. Interrupts are off. False: the CPU refused the
/// entry (`INSTRUCTION_ERROR` says why).
pub fn launch(guest: &mut Guest, registers: &mut Registers) -> bool {
    let host = save_host();
    for (msr, value) in SWAPPED.into_iter().zip(guest.msrs) {
        cpu::wrmsr(msr, value); // zero, or what the guest's own WRMSR left there
    }
    set_register!("cr2", guest.cr2);
    set_register!("dr6", guest.dr6);
    // SAFETY: the VMCS is current and complete, the pointers are to our own memory
    let refused = unsafe { vmx_enter(registers, &mut guest.rax) };
    guest.cr2 = register!("cr2");
    guest.dr6 = register!("dr6");
    guest.msrs = SWAPPED.map(cpu::rdmsr);
    restore_host(&host);
    if refused != 0 {
        crate::println!("[VT-x refused to enter the guest, error {}]", read(INSTRUCTION_ERROR));
    }
    refused == 0
}
