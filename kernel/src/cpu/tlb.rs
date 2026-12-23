//! Dropping cached address translations: on this CPU, on all CPUs (shootdown), and the one case in which the kernel
//! may write to a page that is read only.
//!
//! A CPU that runs a thread of a program keeps translations of its pages. Before a page is taken away or restricted
//! is relied on, `shootdown` makes every CPU drop them and waits until all did; a CPU that does not answer is
//! reported, and the caller keeps the frames.

use super::{Deadline, apic_write, cli, interrupts_enabled, send_ipi, sti};
use crate::task::MAX_CPUS;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) const VECTOR: u32 = 0x83;
/// How long the other CPUs get to answer (they only need to take an interrupt).
const PATIENCE_MS: u64 = 500;
const WRITE_PROTECT: u64 = 1 << 16;
/// Beyond this many pages a reload of CR3 is cheaper than one `invlpg` each.
const ONE_BY_ONE: u64 = 32;

static WANTED: AtomicU64 = AtomicU64::new(0);
static DONE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// Some CPU ran with CR0.WP off since the boot.
static LIFTED: AtomicBool = AtomicBool::new(false);

fn flush_all() {
    // SAFETY: loading the current root again changes nothing but the cached translations
    unsafe { asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack, preserves_flags)) }
}

/// Drops this CPU's translations of `pages` pages from `start`.
pub fn flush_local(start: u64, pages: u64) {
    if pages > ONE_BY_ONE {
        return flush_all();
    }
    for i in 0..pages {
        // SAFETY: invlpg only drops a cached copy
        unsafe { asm!("invlpg [{}]", in(reg) start + i * 4096, options(nostack, preserves_flags)) }
    }
}

/// Every CPU drops all its translations (but global ones, which user pages never are); false if one did not answer
/// in time. Interrupts should be on: two CPUs asking at once answer each other while they wait.
pub fn shootdown() -> bool {
    let count = crate::task::cpu_count();
    if count <= 1 {
        flush_all();
        return true;
    }
    let generation = WANTED.fetch_add(1, Ordering::SeqCst) + 1;
    // on one CPU from the flush to the last message, so that the one skipped is the one flushed
    let was_on = interrupts_enabled();
    cli();
    let me = crate::task::this_cpu();
    flush_all();
    DONE[me].fetch_max(generation, Ordering::SeqCst);
    for cpu in (0..count).filter(|&cpu| cpu != me) {
        send_ipi(crate::task::apic_of(cpu), 0x4000 | VECTOR);
    }
    if was_on {
        sti();
    }
    let limit = Deadline::after_ms(PATIENCE_MS);
    for cpu in 0..count {
        while DONE[cpu].load(Ordering::SeqCst) < generation {
            if limit.expired() {
                crate::println!("memory: CPU {cpu} did not answer the TLB shootdown, its memory is not reused");
                return false;
            }
            core::hint::spin_loop();
        }
    }
    true
}

/// The interrupt of a shootdown.
pub(super) fn answer() {
    let wanted = WANTED.load(Ordering::SeqCst); // before the flush: what was asked by then is done by it
    flush_all();
    DONE[crate::task::this_cpu()].fetch_max(wanted, Ordering::SeqCst);
    apic_write(0xB0, 0);
}

/// Lets the running kernel code write to read only pages until it returns to a program or the CPU switches threads. Only for a write to a
/// program's page that the program restricted after the kernel had checked the pointer (`process::space`).
pub(super) fn lift_write_protect() {
    LIFTED.store(true, Ordering::Release);
    set_write_protect(false);
}

/// Called at every thread switch and on every return to a program.
pub fn restore_write_protect() {
    if LIFTED.load(Ordering::Acquire) {
        set_write_protect(true);
    }
}

fn set_write_protect(on: bool) {
    // SAFETY: only CR0.WP changes
    unsafe {
        let cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0);
        let wanted = if on { cr0 | WRITE_PROTECT } else { cr0 & !WRITE_PROTECT };
        if wanted != cr0 {
            asm!("mov cr0, {}", in(reg) wanted);
        }
    }
}
