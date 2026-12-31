//! Port I/O, GDT/TSS, IDT, local APIC timer.

use crate::usercopy;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

mod entry;
pub use entry::SYSCALL_MARK;
pub mod features;
pub mod flags;
pub mod ldt;
pub mod msr;
pub mod pmu;
mod syscall;
pub mod tlb;
mod tls;
use entry::INT80_VECTOR;
pub use entry::{USER_CODE, USER_DATA, USER32_CODE};
pub use entry::{load_segments, move_to_alias, set_tls_slot, set_user_mode};
pub use features::{xsave_mask, xsave_size};
pub use tls::{TLS_ENTRY, UserDesc, data_selectors, load_data_selectors, segments};

pub const TIMER_HZ: u64 = 100;
const TIMER_VECTOR: u32 = 32;
const SPURIOUS_VECTOR: u32 = 0xFF;

pub fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags)) }
}

pub fn outw(port: u16, value: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack, preserves_flags)) }
}

pub fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe { asm!("in ax, dx", out("ax") value, in("dx") port, options(nostack, preserves_flags)) }
    value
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

/// Registers of an interrupted task, as pushed by the CPU and the stubs.
#[derive(Clone, Copy)]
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
    pub fn ss(&self) -> u64 {
        self.ss
    }

    /// A 16 bit program starts with segments of its own LDT (`process/win16`).
    pub fn set_segments(&mut self, code: u64, stack: u64) {
        (self.cs, self.ss) = (code, stack);
    }

    /// A thread that has not run yet: kernel segments, interrupts on, and
    /// `argument` in rcx.
    pub fn new(entry: u64, stack: u64, argument: u64) -> Frame {
        let mut saved = [0; 15];
        saved[12] = argument;
        Frame { saved, vector: 0, error: 0, rip: entry, cs: 0x08, rflags: 0x202, rsp: stack, ss: 0x10 }
    }
}

const YIELD_VECTOR: u32 = 0x81;
/// EFLAGS.AC: with SMAP, set while `usercopy` is at work.
const ALIGNMENT_CHECK: u64 = 1 << 18;
const WAKE_VECTOR: u32 = 0x82; // IPI: look for runnable threads

impl Frame {
    /// The registers of a new thread made by `clone`: the same, except that it
    /// gets its own stack and sees 0 as the result of the system call.
    pub fn thread_copy(&self, stack: u64) -> Frame {
        let mut saved = self.saved;
        saved[14] = 0;
        Frame { saved, vector: 0, error: 0, rip: self.rip, cs: self.cs, rflags: self.rflags, rsp: stack, ss: self.ss }
    }

    /// A thread of a 32 bit program, at the start of it.
    pub fn user32(entry: u64, stack: u64) -> Frame {
        Frame { cs: USER32_CODE, ..Frame::user(entry, stack) }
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

pub fn set_fs_base(value: u64) {
    wrmsr(0xC000_0100, value);
}

/// The user GS base of the running thread, which the program may have written itself (WRGSBASE).
pub fn gs_base_now() -> u64 {
    features::read_gs_base()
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
static APIC_BASE: AtomicU64 = AtomicU64::new(0); // the registers' physical address; 0 = x2APIC (MSR access)

/// Is this the code segment of a program in compatibility mode (32 bit: 0x3B, 16 bit: a selector of the LDT)?
fn compat_code(cs: u64) -> bool {
    cs == USER32_CODE || cs & 7 == 7
}

extern "win64" fn interrupt(pointer: *mut Frame) -> *mut Frame {
    // the CPU left EFLAGS.AC as the interrupted code had it, and a program sets it as it likes
    usercopy::shut();
    let mut next = handle(pointer);
    // suspended while it was in the kernel: parked instead of going back
    // SAFETY: the frame that is about to be resumed
    if unsafe { (*next).cs } & 3 == 3 {
        // registers set while it was in the kernel
        crate::task::apply_forced(next);
        if next == pointer && crate::task::must_park() {
            next = crate::task::switch(pointer);
            if unsafe { (*next).cs } & 3 == 3 {
                crate::task::apply_forced(next);
            }
        }
    }
    // A program chooses where its threads, handlers and callbacks start. `iretq` to an address that is none would
    // fault in the kernel: such a program faults in its own mode instead.
    // SAFETY: the frame that is about to be resumed
    unsafe {
        // a late write (below) lifted the write protection for the rest of its system call only
        if (*next).cs & 3 == 3 {
            tlb::restore_write_protect();
        }
        if compat_code((*next).cs) {
            (*next).rip &= 0xFFFF_FFFF;
            // A 32 bit program's own segment could be emptied under `iretq`. A 16 bit one's table changes inside its
            // calls, but its code segments are never freed and `global_free` refuses the current SS.
            if (*next).cs == USER32_CODE {
                (*next).ss = USER_DATA;
            }
        } else if (*next).cs & 3 == 3 && (*next).rip >> 47 != 0 {
            (*next).rip = 0;
        }
    }
    next
}

fn handle(pointer: *mut Frame) -> *mut Frame {
    let frame = unsafe { &*pointer };
    let vector = frame.vector as u32;
    let from_user = frame.cs & 3 == 3;
    let int80 = vector == INT80_VECTOR && from_user;
    if int80 && compat_code(frame.cs) {
        let ended = crate::process::syscall32(unsafe { &mut *pointer });
        return if ended { crate::task::switch(pointer) } else { pointer };
    }
    if vector == SYSCALL_MARK && from_user {
        let ended = crate::process::syscall(unsafe { &mut *pointer });
        return if ended { crate::task::switch(pointer) } else { pointer };
    }
    // a model specific register that the processor refused: the caller is told (`msr`)
    if vector == 13 && !from_user && msr::recover(unsafe { &mut *pointer }) {
        return pointer;
    }
    // a read that may miss (`usercopy::try_read`)
    if vector == 14
        && !from_user
        && let Some(next) = usercopy::fixup(frame.rip)
    {
        // SAFETY: the frame of this exception, sent on to the routine's failure path; the error slot as below
        unsafe { ((*pointer).rip, (*pointer).error) = (next, 0) };
        return pointer;
    }
    // the kernel wrote to a page a program had made read only after the pointer was checked (another thread did it).
    // With SMAP only a write through `usercopy` (AC set): any other is a missed access and must not be let through.
    let through_door = !usercopy::smap() || frame.rflags & ALIGNMENT_CHECK != 0;
    if vector == 14 && !from_user && frame.error & 7 == 3 && through_door {
        let address: u64;
        unsafe { asm!("mov {}, cr2", out(reg) address) }
        if crate::process::write_to_restricted(address) {
            tlb::lift_write_protect();
            // SAFETY: the frame of this exception. The stub takes a nonzero error slot for the flag of a thread to
            // release, so the error code must not stay in it.
            unsafe { (*pointer).error = 0 };
            return pointer;
        }
    }
    // a program's hardware breakpoint or single step (the stub deals with those of kernel mode)
    if vector == 1 && from_user {
        crate::task::take_debug_status();
    }
    // the first use of state that the thread has no room for yet (XFD)
    if vector == 7 && from_user && crate::task::grant_dynamic_state() {
        return pointer;
    }
    // `int 0x80` from a 64 bit program is a fault like any other
    if int80 || vector < 32 && from_user && vector != 2 && vector != 8 {
        let address: u64;
        unsafe { asm!("mov {}, cr2", out(reg) address) }
        // SAFETY: the frame of this exception; `frame` is not used again
        let ended = crate::process::fault(unsafe { &mut *pointer }, address);
        return if ended { crate::task::switch(pointer) } else { pointer };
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
        // SMAP stops accesses to pages that are there (error bit 0) and belong to a program
        if vector == 14 && !through_door && frame.error & 1 != 0 && crate::process::user_page(cr2) {
            crate::println!("SMAP: the kernel touched a program's memory outside usercopy");
        }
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
    // whatever woke an idle processor ends its sleep, the TLB message included
    crate::power::woke();
    if vector == tlb::VECTOR {
        tlb::answer();
        return pointer;
    }
    if vector != SPURIOUS_VECTOR {
        apic_write(0xB0, 0); // end of interrupt
    }
    if vector == TIMER_VECTOR {
        // one-shot: a full period again; the scheduler shortens it for a sleeper that is due earlier
        apic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed));
        crate::power::tick();
    }
    if crate::irq::handles(vector) {
        // a device: the handler runs after the EOI (edge triggered messages), and a woken thread may get the CPU
        return if crate::irq::dispatch(vector) { crate::task::switch(pointer) } else { pointer };
    }
    if vector == TIMER_VECTOR || vector == WAKE_VECTOR {
        if vector == TIMER_VECTOR {
            crate::task::perf_timer(frame, crate::process::current_id());
        }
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

fn apic_write(reg: u32, value: u32) {
    match APIC_BASE.load(Ordering::Relaxed) {
        0 => wrmsr(0x800 + (reg >> 4), value as u64),
        base => unsafe { (crate::phys::ptr::<u32>(base + reg as u64)).write_volatile(value) },
    }
}

fn apic_read(reg: u32) -> u32 {
    match APIC_BASE.load(Ordering::Relaxed) {
        0 => rdmsr(0x800 + (reg >> 4)) as u32,
        base => unsafe { (crate::phys::ptr::<u32>(base + reg as u64)).read_volatile() },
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
        base => unsafe { (crate::phys::ptr::<u32>(base + 0x390)).read_volatile() },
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
    entry::load_ap_tables(cpu);
    harden();
    guard_user_memory();
    features::enable(cpu);
    wrmsr(0x1B, rdmsr(0x1B) | 0x800 | if APIC_BASE.load(Ordering::Relaxed) == 0 { 0x400 } else { 0 });
    apic_write(0xF0, 0x100 | SPURIOUS_VECTOR);
    apic_write(0x350, 0x10000);
    apic_write(0x3E0, 3);
    timer_start();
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
    // faults of the x87 and SSE units arrive as exceptions 16 and 19 (CR0.NE, CR4.OSFXSR and OSXMMEXCPT)
    let mut cr4_bits = 3u64 << 9;
    if has(7, extended.ebx) {
        cr4_bits |= 1 << 20; // SMEP
    }
    unsafe {
        let (cr0, cr4): (u64, u64);
        asm!("mov {}, cr0", out(reg) cr0);
        asm!("mov cr0, {}", in(reg) cr0 | 1 << 18 | 1 << 16 | 1 << 5); // AM: programs may check alignment
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) cr4 | cr4_bits);
    }
}

/// SMAP, on the calling CPU, where it has it: from here the kernel reaches a program's memory only through
/// `usercopy`. Only with the kernel's own page tables, which mark nothing of the kernel as the user's.
pub fn guard_user_memory() {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    if __cpuid(0).eax < 7 || __cpuid_count(7, 0).ebx >> 20 & 1 == 0 {
        return;
    }
    usercopy::use_smap();
    unsafe {
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) cr4 | 1 << 21);
    }
    usercopy::shut();
}

/// What `harden` and `guard_user_memory` achieved on the calling CPU: (CR0.WP, EFER.NXE, SMEP, UMIP, SMAP).
pub fn hardening() -> (bool, bool, bool, bool, bool) {
    let (cr0, cr4): (u64, u64);
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0);
        asm!("mov {}, cr4", out(reg) cr4);
    }
    (cr0 >> 16 & 1 != 0, efer() >> 11 & 1 != 0, cr4 >> 20 & 1 != 0, cr4 >> 11 & 1 != 0, cr4 >> 21 & 1 != 0)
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
    features::enable(0);
    TSC_PER_SECOND.store(tsc_per_second, Ordering::Relaxed);
    unsafe { entry::load_tables() }
    timer_init(tsc_per_second);
}
