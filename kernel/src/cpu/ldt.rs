//! The local descriptor table of 16 bit Windows programs (`process/win16`): one page per CPU, shown at the alias so
//! that both views of a program have it, filled with the running program's descriptors when its thread gets the CPU.
//! No other thread runs with a loaded LDT. DS and ES of such a thread are its own, unlike those of other threads; FS and
//! GS are loaded here too, as only now their selectors have a table to refer to.

use crate::task::MAX_CPUS;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

pub const ENTRIES: usize = 256;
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

/// Whether loading `selector` into a data segment register in ring 0 cannot fault with the table `descriptors`: a null
/// selector, one of the GDT the thread has had there, or one of a present data or readable code segment of ring 3
/// inside the table. A program can free a segment that a register still holds.
fn loadable(descriptors: &[u64], selector: u16) -> bool {
    if selector & !3 == 0 || selector & 4 == 0 {
        return true;
    }
    let Some(&d) = descriptors.get((selector >> 3) as usize) else { return false };
    // present, DPL 3, not a system segment; code (bit 43) has to be readable (bit 41)
    d >> 44 & 0xF == 0xF && (d & 1 << 43 == 0 || d & 1 << 41 != 0)
}

fn load_data(descriptors: &[u64], selectors: [u16; 2]) {
    let [ds, es] = selectors.map(|s| if loadable(descriptors, s) { s } else { 0 });
    // SAFETY: the kernel does not use DS and ES; the selectors cannot fault with the loaded table (checked), or are
    // ones the thread has had in these registers
    unsafe { asm!("mov ds, {0:x}", "mov es, {1:x}", in(reg) ds, in(reg) es) }
}

/// DS and ES as they are now.
pub fn data_segments() -> [u16; 2] {
    let (ds, es): (u16, u16);
    // SAFETY: reading two registers
    unsafe { asm!("mov {0:x}, ds", "mov {1:x}, es", out(reg) ds, out(reg) es) }
    [ds, es]
}

/// Fills this CPU's table with `table` and loads it; returns the copy. Interrupts are off.
fn load_table(cpu: usize, table: &[AtomicU64]) -> &'static [u64] {
    const LLDT_SELECTOR: u16 = GDT_SLOT as u16 * 8;
    let page = TABLE_OF[cpu].load(Ordering::Relaxed);
    // SAFETY: this CPU's page, which only this CPU changes, with interrupts off; no access through the table happens
    // in the kernel meanwhile
    let entries = unsafe { &mut (&mut (*page).0)[..ENTRIES] };
    for (i, entry) in entries.iter_mut().enumerate() {
        *entry = table.get(i).map_or(0, |d| d.load(Ordering::Relaxed));
    }
    // SAFETY: the GDT's descriptor of this page
    unsafe { asm!("lldt {0:x}", in(reg) LLDT_SELECTOR) }
    LOADED[cpu].store(true, Ordering::Relaxed);
    entries
}

/// After a call of the running 16 bit program that may have changed its table: the table and DS and ES anew.
/// Interrupts are off.
pub fn reload(table: &[AtomicU64], data: [u16; 2]) {
    let entries = load_table(crate::task::this_cpu(), table);
    load_data(entries, data);
}

/// Before a user thread runs on this CPU: its table, DS and ES, and FS and GS (None: not a 16 bit program).
/// Interrupts are off.
pub fn set(cpu: usize, table: Option<(&[AtomicU64], [u16; 2], [u16; 2])>) {
    match table {
        Some((table, data, extra)) => {
            let descriptors = load_table(cpu, table);
            load_data(descriptors, data);
            // `tls::load` has nulled the table's selectors: it ran without the table
            // only selectors of the table: the global ones `tls::load` has dealt with
            let [fs, gs] = extra;
            if fs & 4 != 0 && loadable(descriptors, fs) {
                // SAFETY: a segment of the loaded table that cannot fault (checked)
                unsafe { asm!("mov fs, {0:x}", in(reg) fs) }
            }
            if gs & 4 != 0 && loadable(descriptors, gs) {
                // SAFETY: as for FS
                unsafe { asm!("mov gs, {0:x}", in(reg) gs) }
            }
        }
        None => {
            if LOADED[cpu].load(Ordering::Relaxed) {
                LOADED[cpu].store(false, Ordering::Relaxed);
                load_data(&[], [super::USER_DATA as u16; 2]);
                // SAFETY: a null selector: no table
                unsafe { asm!("lldt {0:x}", in(reg) 0u16) }
            }
        }
    }
}
