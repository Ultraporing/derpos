//! Port I/O, GDT/TSS, IDT, local APIC timer.

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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

pub fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi) }
    (hi as u64) << 32 | lo as u64
}

pub fn wrmsr(msr: u32, value: u64) {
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
    "mov rsp, rax", // the frame to resume, possibly another thread's
    // after a switch the error slot points to the old thread's on_cpu flag
    "mov rax, [rsp + 128]",
    "test rax, rax",
    "jz 3f",
    "mov byte ptr [rax], 0",
    "3:",
    // A frame made by `syscall` (vector 0x80) goes back with sysret, which is
    // faster than iretq. rcx and r11 are free then, by the syscall ABI. Not for
    // a return address above the lower half of the address space.
    "cmp qword ptr [rsp + 120], 0x80",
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
    handler = sym interrupt,
);

unsafe extern "C" {
    static isr_stubs: u8;
}

/// Registers of an interrupted task, as pushed by the CPU and the stubs.
#[repr(C)]
pub struct Frame {
    pub saved: [u64; 15], // r15 first, rax last
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    ss: u64,
}

impl Frame {
    /// A thread that has not run yet: kernel segments, interrupts on, and
    /// `argument` in rcx.
    pub fn new(entry: u64, stack: u64, argument: u64) -> Frame {
        let mut saved = [0; 15];
        saved[12] = argument;
        Frame { saved, vector: 0, error: 0, rip: entry, cs: 0x08, rflags: 0x202, rsp: stack, ss: 0x10 }
    }
}

const YIELD_VECTOR: u32 = 0x81;
const WAKE_VECTOR: u32 = 0x82; // IPI: look for runnable threads
const SYSCALL_VECTOR: u32 = 0x80; // only made by the syscall entry
const USER_CODE: u64 = 0x33; // as on Linux
const USER_DATA: u64 = 0x2B;

impl Frame {
    /// The registers of a new thread made by `clone`: the same, except that it
    /// gets its own stack and sees 0 as the result of the system call.
    pub fn thread_copy(&self, stack: u64) -> Frame {
        let mut saved = self.saved;
        saved[14] = 0;
        Frame { saved, vector: 0, error: 0, rip: self.rip, cs: self.cs, rflags: self.rflags, rsp: stack, ss: self.ss }
    }

    /// A thread that starts in user mode.
    pub fn user(entry: u64, stack: u64) -> Frame {
        Frame {
            saved: [0; 15],
            vector: 0,
            error: 0,
            rip: entry,
            cs: USER_CODE,
            rflags: 0x202,
            rsp: stack,
            ss: USER_DATA,
        }
    }
}

// `syscall` leaves the user stack in place: switch to the thread's kernel stack
// and build the same frame an interrupt would. GS is swapped back at once, so
// nothing else has to care about it. The return path is iretq.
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
    "push 0x80",
    "swapgs",
    "jmp isr_common",
);

/// Per CPU: kernel stack for `syscall`, scratch for the user stack pointer.
#[repr(C)]
struct SyscallStack {
    kernel: AtomicU64,
    user: AtomicU64,
}

static SYSCALL_STACKS: [SyscallStack; crate::task::MAX_CPUS] =
    [const { SyscallStack { kernel: AtomicU64::new(0), user: AtomicU64::new(0) } }; crate::task::MAX_CPUS];
static TSS_OF: [AtomicU64; crate::task::MAX_CPUS] = [const { AtomicU64::new(0) }; crate::task::MAX_CPUS];

/// Enables `syscall` on this CPU and remembers its TSS.
fn syscall_init(cpu: usize, tss: *const Tss) {
    unsafe extern "C" {
        fn syscall_entry();
    }
    TSS_OF[cpu].store(tss as u64, Ordering::Relaxed);
    wrmsr(0xC000_0080, rdmsr(0xC000_0080) | 1); // EFER.SCE
    // kernel segments on entry (0x08), and for sysret user code 0x23 + 16 = 0x33, stack 0x23 + 8 = 0x2B
    wrmsr(0xC000_0081, 0x23 << 48 | 0x08 << 32);
    wrmsr(0xC000_0082, syscall_entry as *const () as u64);
    wrmsr(0xC000_0084, 0x4_7700); // clear IF, DF, TF, IOPL, NT, AC
    wrmsr(0xC000_0102, &SYSCALL_STACKS[cpu] as *const SyscallStack as u64);
}

/// Where this CPU goes when it leaves user mode.
pub fn set_kernel_stack(cpu: usize, top: u64) {
    SYSCALL_STACKS[cpu].kernel.store(top, Ordering::Relaxed);
    let tss = TSS_OF[cpu].load(Ordering::Relaxed) as *mut Tss;
    if !tss.is_null() {
        unsafe { (&raw mut (*tss).rsp).cast::<u64>().write_unaligned(top) }
    }
}

pub fn set_fs_base(value: u64) {
    wrmsr(0xC000_0100, value);
}

/// The user GS base of the running thread (what `set_gs_base` last wrote).
pub fn gs_base_now() -> u64 {
    rdmsr(0xC000_0101)
}

/// The base of GS in user mode (the kernel's own is swapped in only inside `syscall_entry`).
pub fn set_gs_base(value: u64) {
    wrmsr(0xC000_0101, value);
}

static TSC_BASE: AtomicU64 = AtomicU64::new(0); // TSC at the start of the clock
static TSC_PER_TICK: AtomicU64 = AtomicU64::new(0); // 0 before calibration
static BOOT_APIC_ID: AtomicU32 = AtomicU32::new(0);
static TIMER_COUNT: AtomicU32 = AtomicU32::new(0);
static HALTING: AtomicBool = AtomicBool::new(false);
static TSC_PER_SECOND: AtomicU64 = AtomicU64::new(0);

/// TSC ticks per second (0 before calibration).
pub fn tsc_per_second() -> u64 {
    TSC_PER_SECOND.load(Ordering::Relaxed)
}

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
    let next = handle(pointer);
    // A program chooses where its threads, handlers and callbacks start. `iretq` to an address that is none would
    // fault in the kernel: such a program faults in its own mode instead.
    // SAFETY: the frame that is about to be resumed
    unsafe {
        if (*next).cs & 3 == 3 && (*next).rip >> 47 != 0 {
            (*next).rip = 0;
        }
    }
    next
}

fn handle(pointer: *mut Frame) -> *mut Frame {
    let frame = unsafe { &*pointer };
    let vector = frame.vector as u32;
    let from_user = frame.cs & 3 == 3;
    if vector == SYSCALL_VECTOR && from_user {
        let ended = crate::process::syscall(unsafe { &mut *pointer });
        return if ended { crate::task::switch(pointer) } else { pointer };
    }
    if vector < 32 && from_user && vector != 2 && vector != 8 {
        let address: u64;
        unsafe { asm!("mov {}, cr2", out(reg) address) }
        crate::process::fault(frame, address);
        return crate::task::switch(pointer);
    }
    if vector == 2 && HALTING.load(Ordering::SeqCst) {
        halt_forever(); // another CPU failed
    }
    #[cfg(feature = "linux-drivers")]
    if vector == 6 && !from_user && crate::lx::warn::handle(frame.rip) {
        // SAFETY: the frame of this exception; execution goes on behind the two byte instruction
        unsafe { (*pointer).rip += 2 };
        return pointer;
    }
    if vector < 32 {
        if vector != 3 {
            stop_other_cpus();
        }
        let cr2: u64;
        unsafe { asm!("mov {}, cr2", out(reg) cr2) }
        crate::console::CONSOLE.force_unlock();
        crate::console::set_color(
            crate::console::WHITE,
            if vector == 3 { crate::console::BLUE } else { crate::console::RED },
        );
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
    if vector != SPURIOUS_VECTOR {
        apic_write(0xB0, 0); // end of interrupt
    }
    if vector == TIMER_VECTOR {
        // one-shot: a full period again; the scheduler shortens it for a sleeper that is due earlier
        apic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed));
    }
    if crate::irq::handles(vector) {
        // a device: the handler runs after the EOI (edge triggered messages), and a woken thread may get the CPU
        return if crate::irq::dispatch(vector) { crate::task::switch(pointer) } else { pointer };
    }
    if vector == TIMER_VECTOR || vector == WAKE_VECTOR {
        if from_user {
            crate::process::killed(unsafe { &mut *pointer });
        }
        if vector == TIMER_VECTOR {
            crate::task::charge();
        }
        crate::task::switch(pointer)
    } else {
        pointer
    }
}

/// Timer ticks (10 ms) since start, read from the TSC: it stays exact however often the APIC timer fires.
pub fn ticks() -> u64 {
    match TSC_PER_TICK.load(Ordering::Relaxed) {
        0 => 0,
        per_tick => rdtsc().wrapping_sub(TSC_BASE.load(Ordering::Relaxed)) / per_tick,
    }
}

/// TSC value `microseconds` from now (saturating).
pub fn tsc_after_us(microseconds: u64) -> u64 {
    rdtsc().saturating_add((TSC_PER_SECOND.load(Ordering::Relaxed) as u128 * microseconds as u128 / 1_000_000) as u64)
}

/// Makes this CPU's timer fire at the TSC value `deadline` if that is sooner than it would anyway.
/// The timer runs one-shot (the interrupt handler arms the next full period), so a shorter wait is one register write.
pub fn timer_arm_before(deadline: u64) {
    let per_tick = TSC_PER_TICK.load(Ordering::Relaxed);
    if per_tick == 0 {
        return;
    }
    let period = TIMER_COUNT.load(Ordering::Relaxed) as u128;
    let remaining = deadline.saturating_sub(rdtsc()) as u128;
    let count = (remaining * period / per_tick as u128).clamp(1, period) as u32;
    let current = apic_read(0x390);
    if current == 0 || count < current {
        apic_write(0x380, count);
    }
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

// null, kernel code and data, TSS (two slots), user data and code
const GDT_INITIAL: [u64; 7] = [0, 0x00AF9A000000FFFF, 0x00CF92000000FFFF, 0, 0, 0x00CFF2000000FFFF, 0x00AFFA000000FFFF];
static mut GDT: [u64; 7] = GDT_INITIAL;
static mut TSS: Tss =
    Tss { reserved0: 0, rsp: [0; 3], reserved1: 0, ist: [0; 7], reserved2: 0, reserved3: 0, iomap_base: 104 };
static mut FAULT_STACK: Stack = Stack([0; 8192]);
static mut IDT: [IdtEntry; 256] =
    [IdtEntry { offset_low: 0, selector: 0, ist: 0, flags: 0, offset_mid: 0, offset_high: 0, zero: 0 }; 256];

/// Fills in the TSS descriptor and loads GDT, segments and task register.
unsafe fn load_gdt(gdt: &mut [u64; 7], tss: &Tss) {
    let base = tss as *const Tss as u64;
    let limit = size_of::<Tss>() as u64 - 1;
    gdt[3] = limit | (base & 0xFF_FFFF) << 16 | 0x89 << 40 | (base >> 24 & 0xFF) << 56;
    gdt[4] = base >> 32;
    unsafe {
        let gdtr = TablePointer { limit: 55, base: gdt.as_ptr() as u64 };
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

/// Must run once, with interrupts disabled.
unsafe fn load_tables() {
    unsafe {
        let tss = &raw mut TSS;
        (*tss).ist[0] = (&raw mut FAULT_STACK) as u64 + 8192;
        load_gdt(&mut *(&raw mut GDT), &*tss);
        syscall_init(0, tss);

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
        load_idt();
    }
}

unsafe fn load_idt() {
    let idtr = TablePointer { limit: 4095, base: &raw const IDT as u64 };
    unsafe { asm!("lidt [{}]", in(reg) &idtr) }
}

fn apic_write(reg: u32, value: u32) {
    match APIC_BASE.load(Ordering::Relaxed) {
        0 => wrmsr(0x800 + (reg >> 4), value as u64),
        base => unsafe { ((base + reg as u64) as *mut u32).write_volatile(value) },
    }
}

fn apic_read(reg: u32) -> u32 {
    match APIC_BASE.load(Ordering::Relaxed) {
        0 => rdmsr(0x800 + (reg >> 4)) as u32,
        base => unsafe { ((base + reg as u64) as *const u32).read_volatile() },
    }
}

/// The boot CPU's APIC id, where device messages are sent; None if it does not fit the 8 bits of an MSI address.
pub fn message_destination() -> Option<u32> {
    Some(BOOT_APIC_ID.load(Ordering::Relaxed)).filter(|&id| id < 256)
}

pub fn apic_id() -> u32 {
    let id = apic_read(0x20);
    if APIC_BASE.load(Ordering::Relaxed) == 0 { id } else { id >> 24 }
}

fn send_ipi(destination: u32, command: u32) {
    if APIC_BASE.load(Ordering::Relaxed) == 0 {
        wrmsr(0x830, (destination as u64) << 32 | command as u64);
    } else {
        apic_write(0x310, destination << 24);
        apic_write(0x300, command);
        let limit = Deadline::after_ms(10);
        while apic_read(0x300) & 0x1000 != 0 && !limit.expired() {
            core::hint::spin_loop();
        }
    }
}

/// Wakes the idle CPUs so that they pick up a thread that has become runnable.
/// Makes one CPU look for a better thread to run.
pub fn reschedule(apic_id: u32) {
    send_ipi(apic_id, 0x4000 | WAKE_VECTOR); // fixed
}

/// Busy wait (works with interrupts off and before the scheduler).
pub fn delay_us(microseconds: u64) {
    let end = rdtsc() + TSC_PER_SECOND.load(Ordering::Relaxed) / 1_000_000 * microseconds;
    while rdtsc() < end {
        core::hint::spin_loop();
    }
}

/// INIT, then two start-up IPIs: the CPU begins at `page` * 4096 in real mode.
pub fn start_ap(apic: u32, page: u8) {
    send_ipi(apic, 0x4500);
    delay_us(10_000);
    for _ in 0..2 {
        send_ipi(apic, 0x4600 | page as u32);
        delay_us(200);
    }
}

/// For fatal errors: an NMI halts every other CPU.
pub fn stop_other_cpus() {
    if !HALTING.swap(true, Ordering::SeqCst) {
        send_ipi(0, 0xC4400); // NMI, all excluding self
    }
}

pub fn efer() -> u64 {
    rdmsr(0xC000_0080)
}

/// Local APIC timer (one-shot, re-armed by every interrupt), calibrated against the TSC. The 8259 and PIT are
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
    TIMER_COUNT.store((u32::MAX - current).max(1), Ordering::Relaxed);
    TSC_BASE.store(rdtsc(), Ordering::Relaxed);
    TSC_PER_TICK.store((tsc_per_second / TIMER_HZ).max(1), Ordering::Relaxed);
    BOOT_APIC_ID.store(apic_id(), Ordering::Relaxed);
    timer_start();
}

fn timer_start() {
    apic_write(0x320, TIMER_VECTOR); // one-shot
    apic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed));
}

/// Tables, local APIC and timer of an additional CPU. Interrupts are off.
pub fn init_ap(cpu: usize) {
    // each CPU needs its own TSS, and so its own GDT and fault stack
    let tss = alloc::boxed::Box::leak(alloc::boxed::Box::new(Tss {
        reserved0: 0,
        rsp: [0; 3],
        reserved1: 0,
        ist: [0; 7],
        reserved2: 0,
        reserved3: 0,
        iomap_base: 104,
    }));
    let stack = alloc::boxed::Box::leak(alloc::boxed::Box::new(Stack([0; 8192])));
    tss.ist[0] = stack as *mut Stack as u64 + 8192;
    let gdt = alloc::boxed::Box::leak(alloc::boxed::Box::new(GDT_INITIAL));
    unsafe {
        load_gdt(gdt, tss);
        syscall_init(cpu, tss);
        load_idt();
    }
    harden();
    if xsave_size() != 0 {
        enable_xsave(xsave_mask());
    }
    wrmsr(0x1B, rdmsr(0x1B) | 0x800 | if APIC_BASE.load(Ordering::Relaxed) == 0 { 0x400 } else { 0 });
    apic_write(0xF0, 0x100 | SPURIOUS_VECTOR);
    apic_write(0x350, 0x10000);
    apic_write(0x3E0, 3);
    timer_start();
}

/// Bytes of one XSAVE area (0: XSAVE is not used, FXSAVE is) and the state it holds.
static XSAVE_SIZE: AtomicU64 = AtomicU64::new(0);
static XSAVE_MASK: AtomicU64 = AtomicU64::new(0);

pub fn xsave_size() -> usize {
    XSAVE_SIZE.load(Ordering::Relaxed) as usize
}

pub fn xsave_mask() -> u64 {
    XSAVE_MASK.load(Ordering::Relaxed)
}

/// Turns on XSAVE with the vector state the CPU offers (SSE, AVX, AVX-512 as far
/// as the saved state is known), on the calling CPU.
fn enable_xsave(mask: u64) {
    unsafe {
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) cr4 | 1 << 18); // OSXSAVE
        asm!("xsetbv", in("ecx") 0, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
    }
}

/// Switches on what the CPU offers against attacks from user mode, on the calling CPU: write protect in
/// supervisor mode (CR0.WP, read-only pages stay read-only for the kernel too), SMEP (the kernel never runs code
/// from a user page: a kernel bug cannot be turned into "jump to the program's memory"). UMIP is left off on
/// purpose: some guest programs (copy protection, runtimes) read the descriptor tables with SGDT/SIDT/SMSW and would
/// fault. Protections must not take away what a guest program uses; they guard the kernel, not the guest's habits.
fn harden() {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let extended = if __cpuid(0).eax >= 7 { __cpuid_count(7, 0) } else { __cpuid(0) };
    let has = |bit: u32, reg: u32| __cpuid(0).eax >= 7 && reg >> bit & 1 != 0;
    let mut cr4_bits = 0u64;
    if has(7, extended.ebx) {
        cr4_bits |= 1 << 20; // SMEP
    }
    unsafe {
        let (cr0, cr4): (u64, u64);
        asm!("mov {}, cr0", out(reg) cr0);
        asm!("mov cr0, {}", in(reg) cr0 | 1 << 16);
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) cr4 | cr4_bits);
    }
}

/// What `harden` achieved on the calling CPU: (CR0.WP, EFER.NXE, SMEP, UMIP, SMAP offered by the CPU).
pub fn hardening() -> (bool, bool, bool, bool, bool) {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let (cr0, cr4): (u64, u64);
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0);
        asm!("mov {}, cr4", out(reg) cr4);
    }
    let smap = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx >> 20 & 1 != 0;
    (cr0 >> 16 & 1 != 0, efer() >> 11 & 1 != 0, cr4 >> 20 & 1 != 0, cr4 >> 11 & 1 != 0, smap)
}

/// XSAVE on the boot CPU; the others follow in `init_ap`.
fn init_vectors() {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let (max, features) = (__cpuid(0).eax, __cpuid(1));
    if max < 0xD || features.ecx >> 26 & 1 == 0 {
        return; // old CPU: FXSAVE and SSE only
    }
    // x87, SSE, AVX, the AVX-512 mask and upper halves
    let mask = __cpuid_count(0xD, 0).eax as u64 & 0xE7;
    if mask & 3 != 3 {
        return;
    }
    enable_xsave(mask);
    let size = __cpuid_count(0xD, 0).ebx as u64;
    XSAVE_MASK.store(mask, Ordering::Relaxed);
    XSAVE_SIZE.store(size.max(576), Ordering::Relaxed);
}

/// What the vector units can do, for the boot message.
pub fn vector_text() -> &'static str {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let mask = xsave_mask();
    let (leaf7, max) = (__cpuid_count(7, 0), __cpuid(0).eax);
    if mask & 0xE0 == 0xE0 && max >= 7 && leaf7.ebx >> 16 & 1 != 0 {
        "SSE2, AVX, AVX-512 (XSAVE)"
    } else if mask & 4 != 0 && max >= 7 && leaf7.ebx >> 5 & 1 != 0 {
        "SSE2, AVX, AVX2 (XSAVE)"
    } else if mask & 4 != 0 {
        "SSE2, AVX (XSAVE)"
    } else {
        "SSE2 (FXSAVE)"
    }
}

pub fn init(tsc_per_second: u64) {
    cli();
    harden();
    init_vectors();
    TSC_PER_SECOND.store(tsc_per_second, Ordering::Relaxed);
    unsafe { load_tables() }
    timer_init(tsc_per_second);
}
