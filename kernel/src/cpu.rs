//! Port I/O, GDT/TSS, IDT, local APIC timer.

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering};

pub const TIMER_HZ: u64 = 100;
const TIMER_VECTOR: u32 = 32;
const SPURIOUS_VECTOR: u32 = 0xFF;

pub fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags)) }
}

pub fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe { asm!("in al, dx", out("al") value, in("dx") port, options(nostack, preserves_flags)) }
    value
}

pub fn cli() {
    unsafe { asm!("cli", options(nostack)) }
}

pub fn sti() {
    unsafe { asm!("sti", options(nostack)) }
}

pub fn halt() {
    unsafe { asm!("hlt", options(nostack)) }
}

pub fn interrupts_enabled() -> bool {
    let flags: u64;
    unsafe { asm!("pushfq", "pop {}", out(reg) flags) }
    flags & 0x200 != 0
}

pub fn halt_forever() -> ! {
    loop {
        cli();
        halt();
    }
}

pub fn rdtsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi) }
    (hi as u64) << 32 | lo as u64
}

fn wrmsr(msr: u32, value: u64) {
    unsafe { asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32) }
}

// Every stub is 16 bytes apart, so stub n lives at isr_stubs + 16 * n.
global_asm!(
    ".balign 16",
    ".global isr_stubs",
    "isr_stubs:",
    ".set vector, 0",
    ".rept 256",
    ".balign 16",
    ".if (vector == 8) || ((vector >= 10) && (vector <= 14)) || (vector == 17) || (vector == 21) || (vector == 29) || (vector == 30)",
    ".else",
    "push 0",
    ".endif",
    "push vector",
    "jmp isr_common",
    ".set vector, vector + 1",
    ".endr",
    "isr_common:",
    "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
    "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
    "cld",
    "mov rcx, rsp",
    "sub rsp, 32",
    "call {handler}",
    "mov rsp, rax", // the frame to resume, possibly another task's
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "iretq",
    handler = sym interrupt,
);

unsafe extern "C" {
    static isr_stubs: u8;
}

/// Registers of an interrupted task, as pushed by the CPU and the stubs.
#[repr(C)]
pub struct Frame {
    saved: [u64; 15],
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

impl Frame {
    /// A task that has not run yet: kernel segments, interrupts on.
    pub fn new(entry: u64, stack: u64) -> Frame {
        Frame { saved: [0; 15], vector: 0, error: 0, rip: entry, cs: 0x08, rflags: 0x202, rsp: stack, ss: 0x10 }
    }
}

const YIELD_VECTOR: u32 = 0x81;

static TICKS: AtomicU64 = AtomicU64::new(0);
static TSC_PER_SECOND: AtomicU64 = AtomicU64::new(0);

/// A timeout that also expires while interrupts are off (drivers hold locks).
pub struct Deadline(u64);

impl Deadline {
    pub fn after_ms(ms: u64) -> Deadline {
        Deadline(rdtsc().saturating_add(TSC_PER_SECOND.load(Ordering::Relaxed) / 1000 * ms))
    }
    pub fn expired(&self) -> bool {
        rdtsc() > self.0
    }
}
static APIC_BASE: AtomicU64 = AtomicU64::new(0); // 0 = x2APIC (MSR access)

extern "win64" fn interrupt(pointer: *mut Frame) -> *mut Frame {
    let frame = unsafe { &*pointer };
    let vector = frame.vector as u32;
    if vector < 32 {
        let cr2: u64;
        unsafe { asm!("mov {}, cr2", out(reg) cr2) }
        crate::console::CONSOLE.force_unlock();
        crate::console::set_color(crate::console::WHITE, if vector == 3 { crate::console::BLUE } else { crate::console::RED });
        crate::println!("\nCPU exception {vector}, error {:x}, RIP {:016x}, CR2 {cr2:016x}", frame.error, frame.rip);
        if vector != 3 {
            crate::println!("System halted.");
            halt_forever();
        }
        crate::console::set_color(crate::console::LIGHT_GREY, crate::console::BLACK);
        return pointer;
    }
    if vector == YIELD_VECTOR {
        return crate::task::switch(pointer); // software interrupt: no EOI
    }
    if vector == TIMER_VECTOR {
        TICKS.fetch_add(1, Ordering::Relaxed);
    }
    if vector != SPURIOUS_VECTOR {
        apic_write(0xB0, 0); // end of interrupt
    }
    if vector == TIMER_VECTOR { crate::task::switch(pointer) } else { pointer }
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
}

#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp: [u64; 3],
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

#[repr(C, align(16))]
struct Stack([u8; 8192]);

#[derive(Clone, Copy)]
#[repr(C)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    flags: u8,
    offset_mid: u16,
    offset_high: u32,
    zero: u32,
}

static mut GDT: [u64; 5] = [0, 0x00AF9A000000FFFF, 0x00CF92000000FFFF, 0, 0];
static mut TSS: Tss = Tss { reserved0: 0, rsp: [0; 3], reserved1: 0, ist: [0; 7], reserved2: 0, reserved3: 0, iomap_base: 104 };
static mut FAULT_STACK: Stack = Stack([0; 8192]);
static mut IDT: [IdtEntry; 256] =
    [IdtEntry { offset_low: 0, selector: 0, ist: 0, flags: 0, offset_mid: 0, offset_high: 0, zero: 0 }; 256];

/// Must run once, with interrupts disabled.
unsafe fn load_tables() {
    unsafe {
        let tss = &raw mut TSS;
        (*tss).ist[0] = (&raw mut FAULT_STACK) as u64 + 8192;
        let base = tss as u64;
        let limit = size_of::<Tss>() as u64 - 1;
        let gdt = &raw mut GDT;
        (*gdt)[3] = limit | (base & 0xFF_FFFF) << 16 | 0x89 << 40 | (base >> 24 & 0xFF) << 56;
        (*gdt)[4] = base >> 32;
        let gdtr = TablePointer { limit: 39, base: gdt as u64 };
        asm!(
            "lgdt [{gdtr}]",
            "push 0x08",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ax, 0x10",
            "mov ds, ax", "mov es, ax", "mov ss, ax", "mov fs, ax", "mov gs, ax",
            "mov ax, 0x18",
            "ltr ax",
            gdtr = in(reg) &gdtr,
            tmp = out(reg) _,
            out("rax") _,
        );

        let idt = &raw mut IDT;
        let stubs = &raw const isr_stubs as u64;
        for n in 0..256 {
            let handler = stubs + 16 * n as u64;
            (*idt)[n] = IdtEntry {
                offset_low: handler as u16,
                selector: 0x08,
                ist: (n == 8) as u8,
                flags: 0x8E,
                offset_mid: (handler >> 16) as u16,
                offset_high: (handler >> 32) as u32,
                zero: 0,
            };
        }
        let idtr = TablePointer { limit: 4095, base: idt as u64 };
        asm!("lidt [{}]", in(reg) &idtr);
    }
}

fn apic_write(reg: u32, value: u32) {
    match APIC_BASE.load(Ordering::Relaxed) {
        0 => wrmsr(0x800 + (reg >> 4), value as u64),
        base => unsafe { ((base + reg as u64) as *mut u32).write_volatile(value) },
    }
}

/// Local APIC periodic timer, calibrated against the TSC. The 8259 and PIT are
/// not used: modern firmware may leave them unusable.
fn timer_init(tsc_per_second: u64) {
    outb(0x21, 0xFF);
    outb(0xA1, 0xFF);
    let msr = rdmsr(0x1B);
    if msr & 0x400 == 0 {
        APIC_BASE.store(msr & 0x000F_FFFF_FFFF_F000, Ordering::Relaxed);
    }
    wrmsr(0x1B, msr | 0x800);
    apic_write(0xF0, 0x100 | SPURIOUS_VECTOR);
    apic_write(0x350, 0x10000); // mask LINT0 (8259)
    apic_write(0x3E0, 3); // divide by 16
    apic_write(0x320, 0x10000);
    apic_write(0x380, u32::MAX);
    let start = rdtsc();
    while rdtsc() - start < tsc_per_second / TIMER_HZ {
        core::hint::spin_loop();
    }
    let current = match APIC_BASE.load(Ordering::Relaxed) {
        0 => rdmsr(0x839) as u32,
        base => unsafe { ((base + 0x390) as *const u32).read_volatile() },
    };
    apic_write(0x320, 0x20000 | TIMER_VECTOR);
    apic_write(0x380, (u32::MAX - current).max(1));
}

pub fn init(tsc_per_second: u64) {
    cli();
    TSC_PER_SECOND.store(tsc_per_second, Ordering::Relaxed);
    unsafe { load_tables() }
    timer_init(tsc_per_second);
}
