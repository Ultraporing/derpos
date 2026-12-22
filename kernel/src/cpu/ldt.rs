//! The local descriptor table of 16 bit Windows programs (`process/win16`): one page per CPU, shown at the alias so
//! that both views of a program have it, filled with the running program's descriptors when its thread gets the CPU.
//! No other thread runs with a loaded LDT. DS and ES of such a thread are its own, unlike those of other threads.

use crate::task::MAX_CPUS;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

pub const ENTRIES: usize = 64;
/// The GDT slot (two entries) of the table's descriptor.
pub(super) const GDT_SLOT: usize = 9;

#[repr(C, align(4096))]
pub(super) struct Table(pub [u64; 512]);

static TABLE_OF: [AtomicPtr<Table>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
static LOADED: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// The descriptor (two GDT slots) of the CPU's table at `base`.
pub(super) fn register(cpu: usize, table: *mut Table, base: u64) -> [u64; 2] {
    TABLE_OF[cpu].store(table, Ordering::Relaxed);
    let limit = (ENTRIES * 8 - 1) as u64;
    [limit | (base & 0xFF_FFFF) << 16 | 0x82 << 40 | (base >> 24 & 0xFF) << 56, base >> 32]
}

fn load_data(selectors: [u16; 2]) {
    // SAFETY: the kernel does not use DS and ES; the selectors are ones the thread has had in these registers
    // with the table that is loaded now, or the user data segment
    unsafe { asm!("mov ds, {0:x}", "mov es, {1:x}", in(reg) selectors[0], in(reg) selectors[1]) }
}

/// DS and ES as they are now.
pub fn data_segments() -> [u16; 2] {
    let (ds, es): (u16, u16);
    // SAFETY: reading two registers
    unsafe { asm!("mov {0:x}, ds", "mov {1:x}, es", out(reg) ds, out(reg) es) }
    [ds, es]
}

/// Before a user thread runs on this CPU: its table and data segments (None: not a 16 bit program). Interrupts are
/// off.
pub fn set(cpu: usize, table: Option<(&[u64], [u16; 2])>) {
    const LLDT_SELECTOR: u16 = GDT_SLOT as u16 * 8;
    match table {
        Some((descriptors, data)) => {
            let page = TABLE_OF[cpu].load(Ordering::Relaxed);
            // SAFETY: this CPU's page, which no register refers to while the kernel changes it
            unsafe {
                let entries = &mut (*page).0;
                entries[..ENTRIES].fill(0);
                let n = descriptors.len().min(ENTRIES);
                entries[..n].copy_from_slice(&descriptors[..n]);
                asm!("lldt {0:x}", in(reg) LLDT_SELECTOR);
            }
            LOADED[cpu].store(true, Ordering::Relaxed);
            load_data(data);
        }
        None => {
            if LOADED[cpu].load(Ordering::Relaxed) {
                LOADED[cpu].store(false, Ordering::Relaxed);
                load_data([super::USER_DATA as u16; 2]);
                // SAFETY: a null selector: no table
                unsafe { asm!("lldt {0:x}", in(reg) 0u16) }
            }
        }
    }
}
