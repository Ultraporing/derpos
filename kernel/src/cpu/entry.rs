//! How the CPU enters the kernel: interrupt stubs, `syscall`, GDT, TSS and IDT.
//!
//! A 32 bit program runs on page tables of its own that hold nothing but its memory and, supervisor only, the pages
//! needed to enter the kernel. Those have a second mapping at `paging::alias`; IDT, GDT, TSS and the stacks the CPU
//! switches to are loaded with these addresses, which mean the same on both sets of tables. An interrupt from such a
//! program lands on the per CPU entry stack, where the stub switches to the kernel's tables and moves the frame to
//! the thread's kernel stack; the way back is the reverse. The 32 bit code descriptor is present only while a 32 bit
//! thread runs, the 64 bit one and `syscall` are off then: there is no other way into the kernel from such a program.

use super::{ldt, rdmsr, tls, wrmsr};
use crate::paging::{self, alias};
use crate::task::MAX_CPUS;
use alloc::boxed::Box;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

pub const USER_CODE: u64 = 0x33; // as on Linux
pub const USER_DATA: u64 = 0x2B;
pub const USER32_CODE: u64 = 0x3B;
/// `int 0x80`, the system call of 32 bit programs.
pub const INT80_VECTOR: u32 = 0x80;
/// What `syscall_entry` puts where the stubs put their vector: no stub makes it.
pub const SYSCALL_MARK: u32 = 0x100;

// Every stub is 16 bytes apart, so stub n lives at isr_stubs + 16 * n.
global_asm!(
    ".balign 4096",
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
    ".if vector == 1",
    "jmp isr_debug",
    ".else",
    "jmp isr_common",
    ".endif",
    ".set vector, vector + 1",
    ".endr",
    // #DB has a stack of its own: a data breakpoint can fire after `mov ss` only once `syscall` or `int` is in the
    // kernel, before the stack and the page tables are the kernel's. From kernel mode nothing is done but clearing
    // DR6 (no other code, GS, stack or page table is touched). From a program the frame moves to the stack the CPU
    // would have used, which `set_user_mode` leaves above the frame here.
    "isr_debug:",
    "test byte ptr [rsp + 24], 3",
    "jnz 9f",
    "push rax",
    "mov eax, 0xFFFF0FF0",
    "mov dr6, rax",
    "pop rax",
    "add rsp, 16",
    "iretq",
    "9:",
    "push rax",
    "mov rax, [rsp + 64]",
    "sub rax, 64",
    "pop qword ptr [rax]",
    "pop qword ptr [rax + 8]",
    "pop qword ptr [rax + 16]",
    "pop qword ptr [rax + 24]",
    "pop qword ptr [rax + 32]",
    "pop qword ptr [rax + 40]",
    "pop qword ptr [rax + 48]",
    "pop qword ptr [rax + 56]",
    "mov rsp, rax",
    "pop rax",
    "isr_common:",
    // from a 32 bit program (CS 0x3B) or a 16 bit one (a selector of the LDT): on its page tables and the entry stack
    "test byte ptr [rsp + 24], 4",
    "jnz 7f",
    "cmp qword ptr [rsp + 24], 0x3B",
    "jne 1f",
    "7:",
    "push rax",
    "mov rax, [rsp + 64]", // the kernel's view of this process
    "mov cr3, rax",
    "mov rax, [rsp + 72]", // the thread's kernel stack
    "sub rax, 64",
    "pop qword ptr [rax]",
    "pop qword ptr [rax + 8]",
    "pop qword ptr [rax + 16]",
    "pop qword ptr [rax + 24]",
    "pop qword ptr [rax + 32]",
    "pop qword ptr [rax + 40]",
    "pop qword ptr [rax + 48]",
    "pop qword ptr [rax + 56]",
    "mov rsp, rax",
    "pop rax",
    "1:",
    "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
    "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
    "movabs rax, offset isr_low", // leave the alias: calls are relative to the kernel's own addresses
    "jmp rax",
    ".global isr_compat_leave",
    "isr_compat_leave:", // runs at the alias, rsp on the entry stack
    "mov rax, [rsp + 64]", // the program's view
    "mov cr3, rax",
    "pop rax",
    "iretq",
    ".global isr_trampoline_end",
    "isr_trampoline_end:",
    "isr_low:",
    "cld",
    "mov rcx, rsp",
    "sub rsp, 32",
    "call {handler}",
    "mov rsp, rax", // the frame to resume, possibly another thread's
    // after a switch the error slot points to the old thread's on_cpu flag
    "mov rax, [rsp + 128]",
    "test rax, rax",
    "jz 3f",
    "mov byte ptr [rax], 0",
    "3:",
    "test byte ptr [rsp + 144], 4",
    "jnz 6f",
    "cmp qword ptr [rsp + 144], 0x3B",
    "je 6f",
    // A frame made by `syscall` goes back with sysret, which is faster than iretq.
    // rcx and r11 are free then, by the syscall ABI. Not for a return address above
    // the lower half of the address space.
    "cmp qword ptr [rsp + 120], 0x100",
    "jne 5f",
    "mov rax, [rsp + 136]",
    "shr rax, 47",
    "jnz 5f",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "mov rcx, [rsp]",      // rip
    "mov r11, [rsp + 16]", // rflags
    "mov rsp, [rsp + 24]", // the user stack
    "sysretq",
    "5:",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "iretq",
    "6:", // back to a 32 bit program: the iret frame goes to the entry stack
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "push rax",
    "test byte ptr [rsp + 16], 4", // a 16 bit program keeps its own DS and ES (ldt.rs)
    "jnz 8f",
    "mov eax, 0x2B", // iretq cleared the kernel's data segments for the program, which needs them in 32 bit mode
    "mov ds, ax",
    "mov es, ax",
    "8:",
    "push rbx",
    "swapgs",
    "mov rax, gs:[16]", // this CPU's entry stack
    "swapgs",
    "sub rax, 48",
    "mov rbx, [rsp + 8]", // the program's rax
    "mov [rax], rbx",
    "mov rbx, [rsp + 16]",
    "mov [rax + 8], rbx",
    "mov rbx, [rsp + 24]",
    "mov [rax + 16], rbx",
    "mov rbx, [rsp + 32]",
    "mov [rax + 24], rbx",
    "mov rbx, [rsp + 40]",
    "mov [rax + 32], rbx",
    "mov rbx, [rsp + 48]",
    "mov [rax + 40], rbx",
    "pop rbx",
    "mov rsp, rax",
    "movabs rax, offset isr_compat_leave",
    "push rbx",
    "movabs rbx, 0x8000000000", // from the image window to the alias (paging::alias - higher::WINDOW)
    "add rax, rbx",
    "pop rbx",
    "jmp rax",
    handler = sym super::interrupt,
);

// `syscall` leaves the user stack in place: switch to the thread's kernel stack
// and build the same frame an interrupt would. GS is swapped back at once, so
// nothing else has to care about it.
global_asm!(
    ".global syscall_entry",
    "syscall_entry:",
    "swapgs",
    "mov qword ptr gs:[8], rsp",
    "mov rsp, qword ptr gs:[0]",
    "push 0x2B",
    "push qword ptr gs:[8]",
    "push r11",
    "push 0x33",
    "push rcx",
    "push 0",
    "push 0x100",
    "swapgs",
    "jmp isr_common",
);

unsafe extern "C" {
    static isr_stubs: u8;
    static isr_trampoline_end: u8;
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

const TSS_INITIAL: Tss =
    Tss { reserved0: 0, rsp: [0; 3], reserved1: 0, ist: [0; 7], reserved2: 0, reserved3: 0, iomap_base: 104 };

#[repr(C, align(4096))]
struct Stack([u8; 8192]);

/// A table with pages of its own: the 32 bit view then holds nothing that lies beside it.
#[repr(C, align(4096))]
struct Alone<T>(T);

/// Where the CPU puts the frame of an interrupt from a 32 bit program, and on top of it what the stubs need:
/// the kernel's page tables, the thread's kernel stack and the program's page tables.
#[repr(C, align(4096))]
struct EntryStack {
    space: [u8; 4096 - 64],
    slots: [u64; 8],
}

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

const PRESENT: u64 = 1 << 47; // of a segment descriptor
// null, kernel code and data, TSS (two slots), user data, 64 bit user code, 32 bit user code (absent), the slot of a
// 32 bit thread's storage (tls.rs)
type Gdt = [u64; 11];
const GDT_INITIAL: Gdt = [
    0,
    0x00AF9A000000FFFF,
    0x00CF92000000FFFF,
    0,
    0,
    0x00CFF2000000FFFF,
    0x00AFFA000000FFFF,
    0x00CFFA000000FFFF & !PRESENT,
    0,
    0, // the descriptor of the LDT of 16 bit programs (ldt.rs), two slots
    0,
];

static mut GDT: Alone<Gdt> = Alone(GDT_INITIAL);
static mut TSS: Alone<Tss> = Alone(TSS_INITIAL);
static mut FAULT_STACK: Stack = Stack([0; 8192]);
static mut DEBUG_STACK: Stack = Stack([0; 8192]);
/// Where the top of each CPU's debug stack is: the word there names the stack a program's #DB goes to.
static DEBUG_TOP: [AtomicPtr<u64>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
/// The IST entry of #DB ends this far below the end of its stack.
const DEBUG_ROOM: u64 = 16;
static mut IDT: [IdtEntry; 256] =
    [IdtEntry { offset_low: 0, selector: 0, ist: 0, flags: 0, offset_mid: 0, offset_high: 0, zero: 0 }; 256];

/// What `syscall_entry` and the stubs reach through GS.
#[repr(C)]
struct CpuEntry {
    kernel: AtomicU64,    // the thread's kernel stack
    user: AtomicU64,      // scratch for the user stack pointer
    entry_top: AtomicU64, // the slots of the entry stack, as an alias address
}

static ENTRIES: [CpuEntry; MAX_CPUS] =
    [const { CpuEntry { kernel: AtomicU64::new(0), user: AtomicU64::new(0), entry_top: AtomicU64::new(0) } }; MAX_CPUS];
static TSS_OF: [AtomicPtr<Tss>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
static GDT_OF: [AtomicPtr<Gdt>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
static SLOTS_OF: [AtomicPtr<u64>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
static COMPAT: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// Enables `syscall` on this CPU.
fn syscall_init(cpu: usize) {
    unsafe extern "C" {
        fn syscall_entry();
    }
    wrmsr(0xC000_0080, rdmsr(0xC000_0080) | 1); // EFER.SCE
    // kernel segments on entry (0x08), and for sysret user code 0x23 + 16 = 0x33, stack 0x23 + 8 = 0x2B
    wrmsr(0xC000_0081, 0x23 << 48 | 0x08 << 32);
    wrmsr(0xC000_0082, syscall_entry as *const () as u64);
    wrmsr(0xC000_0084, 0x4_7700); // clear IF, DF, TF, IOPL, NT, AC
    wrmsr(0x174, 0); // no sysenter
    wrmsr(0xC000_0102, &ENTRIES[cpu] as *const CpuEntry as u64);
}

/// Fills in the TSS descriptor and loads GDT, segments and task register. `at` is added to the addresses the CPU
/// keeps (0, or the alias once it exists).
unsafe fn load_gdt(gdt: *mut Gdt, tss: *const Tss, at: fn(u64) -> u64) {
    let base = at(tss as u64);
    let limit = size_of::<Tss>() as u64 - 1;
    unsafe {
        (*gdt)[3] = limit | (base & 0xFF_FFFF) << 16 | 0x89 << 40 | (base >> 24 & 0xFF) << 56;
        (*gdt)[4] = base >> 32;
        let gdtr = TablePointer { limit: size_of::<Gdt>() as u16 - 1, base: at(gdt as u64) };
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
    }
}

unsafe fn load_idt(at: fn(u64) -> u64) {
    let idtr = TablePointer { limit: 4095, base: at(&raw const IDT as u64) };
    unsafe { asm!("lidt [{}]", in(reg) &idtr) }
}

/// Points every gate at its stub.
unsafe fn fill_idt(at: fn(u64) -> u64) {
    let stubs = at(&raw const isr_stubs as u64);
    let idt = &raw mut IDT;
    for n in 0..256 {
        let handler = stubs + 16 * n as u64;
        unsafe {
            (*idt)[n] = IdtEntry {
                offset_low: handler as u16,
                selector: 0x08,
                ist: match n {
                    8 => 1,
                    1 => 2,
                    _ => 0,
                },
                // programs may raise `int 0x80`, `int3` and `into`, nothing else
                flags: if [3, 4, INT80_VECTOR as usize].contains(&n) { 0xEE } else { 0x8E },
                offset_mid: (handler >> 16) as u16,
                offset_high: (handler >> 32) as u32,
                zero: 0,
            };
        }
    }
}

fn same(address: u64) -> u64 {
    address
}

/// The boot CPU's tables, before the kernel has page tables of its own. Interrupts are off.
pub(super) unsafe fn load_tables() {
    unsafe {
        let (gdt, tss) = (&raw mut GDT.0, &raw mut TSS.0);
        (*tss).ist[0] = (&raw mut FAULT_STACK) as u64 + 8192;
        let debug_top = (&raw mut DEBUG_STACK) as u64 + 8192 - DEBUG_ROOM;
        (*tss).ist[1] = debug_top;
        DEBUG_TOP[0].store(debug_top as *mut u64, Ordering::Relaxed);
        TSS_OF[0].store(tss, Ordering::Relaxed);
        GDT_OF[0].store(gdt, Ordering::Relaxed);
        load_gdt(gdt, tss, same);
        syscall_init(0);
        fill_idt(same);
        load_idt(same);
    }
}

/// The pages of `length` bytes at `address`, at their alias too.
fn show(address: u64, length: usize, execute: bool) {
    let mut page = address & !0xFFF;
    while page < address + length as u64 {
        paging::alias_page(page, execute);
        page += 4096;
    }
}

/// Moves a CPU's tables to the alias. The kernel's page tables must be active.
unsafe fn move_tables(cpu: usize, gdt: *mut Gdt, tss: *mut Tss, fault_stack: u64, debug_stack: u64) {
    let entry = Box::leak(Box::new(EntryStack { space: [0; 4096 - 64], slots: [0; 8] }));
    show(entry as *const EntryStack as u64, size_of::<EntryStack>(), false);
    show(gdt as u64, size_of::<Gdt>(), false);
    show(tss as u64, size_of::<Tss>(), false);
    show(fault_stack, 8192, false);
    show(debug_stack, 8192, false);
    let debug_top = debug_stack + 8192 - DEBUG_ROOM;
    DEBUG_TOP[cpu].store(debug_top as *mut u64, Ordering::Relaxed);
    let table = Box::leak(Box::new(ldt::Table([0; 512])));
    let table_at = table as *mut ldt::Table as u64;
    show(table_at, size_of::<ldt::Table>(), false);
    let descriptor = ldt::register(cpu, table, alias(table_at));
    // SAFETY: this CPU's table, whose slot no register refers to yet
    unsafe {
        (*gdt)[ldt::GDT_SLOT] = descriptor[0];
        (*gdt)[ldt::GDT_SLOT + 1] = descriptor[1];
    }
    SLOTS_OF[cpu].store(entry.slots.as_mut_ptr(), Ordering::Relaxed);
    ENTRIES[cpu].entry_top.store(alias(entry.slots.as_ptr() as u64), Ordering::Relaxed);
    TSS_OF[cpu].store(tss, Ordering::Relaxed);
    GDT_OF[cpu].store(gdt, Ordering::Relaxed);
    unsafe {
        let ist = (&raw mut (*tss).ist).cast::<u64>();
        ist.write_unaligned(alias(fault_stack) + 8192);
        ist.add(1).write_unaligned(alias(debug_top));
        load_gdt(gdt, tss, alias);
    }
}

/// Once the kernel has page tables: the boot CPU enters the kernel through the alias from now on.
pub fn move_to_alias() {
    let start = &raw const isr_stubs as u64;
    let end = &raw const isr_trampoline_end as u64;
    show(start, (end - start) as usize, true);
    show(&raw const IDT as u64, size_of::<[IdtEntry; 256]>(), false);
    let flags = super::interrupts_enabled();
    super::cli();
    unsafe {
        let (fault, debug) = (&raw mut FAULT_STACK as u64, &raw mut DEBUG_STACK as u64);
        move_tables(0, &raw mut GDT.0, &raw mut TSS.0, fault, debug);
        fill_idt(alias);
        load_idt(alias);
    }
    if flags {
        super::sti();
    }
}

/// Tables of an additional CPU; each has its own TSS, and so its own GDT and fault stack.
pub(super) fn load_ap_tables(cpu: usize) {
    let tss = Box::leak(Box::new(Alone(TSS_INITIAL)));
    let stack = Box::leak(Box::new(Stack([0; 8192])));
    let debug = Box::leak(Box::new(Stack([0; 8192])));
    let gdt = Box::leak(Box::new(Alone(GDT_INITIAL)));
    unsafe {
        move_tables(cpu, &mut gdt.0, &mut tss.0, stack as *mut Stack as u64, debug as *mut Stack as u64);
        syscall_init(cpu);
        load_idt(alias);
    }
}

/// Prepares this CPU for the user thread it is about to run: its kernel stack and, for a 32 bit program, the
/// page tables of the two views (`compat`: the kernel's, the program's). Interrupts are off.
pub fn set_user_mode(cpu: usize, kernel_stack: u64, compat: Option<(u64, u64)>) {
    ENTRIES[cpu].kernel.store(kernel_stack, Ordering::Relaxed);
    let mut top = kernel_stack;
    if let Some((kernel_root, user_root)) = compat {
        let slots = SLOTS_OF[cpu].load(Ordering::Relaxed);
        // SAFETY: this CPU's entry stack, which nothing uses while the kernel runs
        unsafe {
            slots.write_volatile(kernel_root);
            slots.add(1).write_volatile(kernel_stack);
            slots.add(2).write_volatile(user_root);
        }
        top = ENTRIES[cpu].entry_top.load(Ordering::Relaxed);
    }
    let tss = TSS_OF[cpu].load(Ordering::Relaxed);
    if !tss.is_null() {
        unsafe { (&raw mut (*tss).rsp).cast::<u64>().write_unaligned(top) }
    }
    let debug = DEBUG_TOP[cpu].load(Ordering::Relaxed);
    if !debug.is_null() {
        // SAFETY: the word at the top of this CPU's debug stack, which only its #DB stub reads
        unsafe { debug.write_volatile(top) }
    }
    if COMPAT[cpu].swap(compat.is_some(), Ordering::Relaxed) != compat.is_some() {
        let gdt = GDT_OF[cpu].load(Ordering::Relaxed);
        // SAFETY: this CPU's table; no 64 or 32 bit user segment is loaded in kernel mode
        unsafe {
            if compat.is_some() {
                (*gdt)[6] &= !PRESENT;
                (*gdt)[7] |= PRESENT;
                wrmsr(0xC000_0080, rdmsr(0xC000_0080) & !1); // no syscall
            } else {
                (*gdt)[6] |= PRESENT;
                (*gdt)[7] &= !PRESENT;
                (*gdt)[8] = 0;
                tls::load(0, [0, 0]);
                wrmsr(0xC000_0080, rdmsr(0xC000_0080) | 1);
            }
        }
    }
}

/// The segment of the 32 bit thread on this CPU (0: none).
pub fn set_tls_slot(cpu: usize, descriptor: u64) {
    let gdt = GDT_OF[cpu].load(Ordering::Relaxed);
    // SAFETY: this CPU's table, and no register holds this slot while it changes under the kernel
    unsafe { (*gdt)[tls::TLS_ENTRY as usize] = descriptor }
}

/// For the 32 bit thread that enters this CPU: its segment, then FS and GS.
pub fn load_segments(cpu: usize, descriptor: u64, selectors: [u16; 2]) {
    set_tls_slot(cpu, descriptor);
    tls::load(descriptor, selectors);
}
