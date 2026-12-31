//! Starts the other CPUs listed in the ACPI MADT with INIT and start-up IPIs.
//! They enter through a trampoline copied to a free page below 1 MiB, which
//! goes from real mode straight to long mode on the page tables with the identity map (`task::run_idle` leaves them).

use crate::efi::{CONVENTIONAL_MEMORY, MemoryDescriptor};
use crate::{acpi, cpu, paging, phys, println, task};
use core::arch::{asm, global_asm};

// Offsets of the data block at the start of the trampoline.
const CR0: u64 = 8;
const CR3: u64 = 16;
const CR4: u64 = 24;
const EFER: u64 = 32;
const STACK: u64 = 40;
const ENTRY: u64 = 48;
const GDT: u64 = 56;
const GDTR_BASE: u64 = 82;
const JUMP: u64 = 88;

global_asm!(
    ".balign 16",
    ".global ap_trampoline",
    "ap_trampoline:",
    ".code16",
    "jmp 5f",
    ".org ap_trampoline + 8",
    "ap_cr0: .quad 0",
    "ap_cr3: .quad 0",
    "ap_cr4: .quad 0",
    "ap_efer: .quad 0",
    "ap_stack: .quad 0",
    "ap_entry: .quad 0",
    "ap_gdt: .quad 0, 0x00AF9A000000FFFF, 0x00CF92000000FFFF",
    ".2byte 23", // GDT limit at 80, base at 82
    ".4byte 0",
    ".org ap_trampoline + 88",
    ".4byte 0", // far jump target
    ".2byte 0x08",
    ".org ap_trampoline + 96",
    "5:",
    "cli",
    "cld",
    "mov ax, cs",
    "mov ds, ax",
    "mov eax, dword ptr [24]", // CR4; PCIDE needs long mode
    "and eax, 0xFFFDFFFF",
    "mov cr4, eax",
    "mov eax, dword ptr [16]",
    "mov cr3, eax",
    "mov ecx, 0xC0000080", // EFER
    "mov eax, dword ptr [32]",
    "xor edx, edx",
    "wrmsr",
    "lgdt [80]",
    "mov eax, cr0",
    "or eax, 0x80000001", // paging and protection at once
    "mov cr0, eax",
    ".byte 0x66, 0xFF, 0x2E, 88, 0", // jmp far m16:32 [88]
    ".code64",
    "ap_long:",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov rax, qword ptr [rip + ap_cr4]",
    "mov cr4, rax",
    "mov rax, qword ptr [rip + ap_cr0]",
    "mov cr0, rax",
    "mov rsp, qword ptr [rip + ap_stack]",
    "sub rsp, 32",
    "call qword ptr [rip + ap_entry]",
    "ap_trampoline_end:",
);

unsafe extern "C" {
    static ap_trampoline: u8;
    static ap_trampoline_end: u8;
    static ap_long: u8;
}

/// A page below 640 KiB that the firmware reported as free. The kernel's heap
/// starts at 1 MiB, so nothing else uses it.
pub fn find_low_page(map: &[u8], descriptor_size: usize) -> Option<u64> {
    map.chunks_exact(descriptor_size).find_map(|chunk| {
        let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
        let start = d.physical_start.max(0x1000);
        let end = d.physical_start.saturating_add(d.pages.saturating_mul(4096)).min(0xA0000);
        (d.kind == CONVENTIONAL_MEMORY && start + 4096 <= end).then_some(start)
    })
}

extern "win64" fn ap_main() -> ! {
    paging::init_cpu();
    // CPUs are started one at a time, so this is the index it will get
    cpu::init_ap(task::cpus().len());
    task::run_idle()
}

/// Writes `value` into the trampoline copy at `page`.
unsafe fn patch<T>(page: u64, offset: u64, value: T) {
    unsafe { phys::ptr::<T>(page + offset).write_unaligned(value) }
}

pub fn init(low_page: Option<u64>) {
    let Some(info) = acpi::info() else { return };
    let this = cpu::apic_id();
    let others = info.cpus.iter().copied().filter(|&id| id != this);
    if others.clone().next().is_none() {
        return;
    }
    let Some(page) = low_page else {
        println!("smp: no free page below 1 MiB");
        return;
    };
    let (cr0, cr4): (u64, u64);
    unsafe { asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4) }
    // the trampoline goes on at its own physical address once paging is on
    let cr3 = paging::identity_root();
    if cr3 >> 32 != 0 {
        println!("smp: page tables above 4 GiB");
        return;
    }
    unsafe {
        let from = &raw const ap_trampoline;
        let length = &raw const ap_trampoline_end as usize - from as usize;
        core::ptr::copy_nonoverlapping(from, phys::ptr(page), length);
        let long = &raw const ap_long as u64 - from as u64;
        patch(page, GDTR_BASE, (page + GDT) as u32);
        patch(page, JUMP, (page + long) as u32);
        patch(page, CR0, cr0);
        patch(page, CR3, cr3);
        patch(page, CR4, cr4);
        patch(page, EFER, cpu::efer() & !0x400);
        patch(page, ENTRY, ap_main as *const () as u64);
    }
    for id in others.take(task::MAX_CPUS - 1) {
        let before = task::cpus().len();
        unsafe { patch(page, STACK, task::new_stack() as u64) }
        cpu::start_ap(id, (page >> 12) as u8);
        let limit = cpu::Deadline::after_ms(200);
        while task::cpus().len() == before && !limit.expired() {
            core::hint::spin_loop();
        }
        if task::cpus().len() == before {
            // it might still arrive, so the trampoline must not be reused
            println!("smp: CPU with APIC id {id} did not start");
            break;
        }
    }
}
