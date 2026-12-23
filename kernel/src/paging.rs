//! The kernel's own page tables: an identity map (physical == virtual) of all
//! memory the firmware reported, the first 4 GiB, device registers and the
//! framebuffer, in 2 MiB pages. Page 0 stays unmapped to catch null pointers.
//! Only RAM is mapped write-back; everything else is explicitly uncached, so
//! that device registers do not depend on the MTRRs. The framebuffer is mapped
//! write-combining.

use crate::efi::MemoryDescriptor;
use crate::higher;
use crate::pci;
use crate::phys;
use crate::sync::Lock;
use alloc::alloc::{Layout, alloc_zeroed};
use core::arch::asm;

const PRESENT_WRITE: u64 = 3;
const HUGE: u64 = 0x80;
const UNCACHED: u64 = 0x18; // PCD | PWT: PAT entry 3
const PAT_HUGE: u64 = 1 << 12; // selects PAT entry 4 in a 2 MiB page
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const LARGE: u64 = 2 << 20;
const LIMIT: u64 = phys::SPAN;

/// A zeroed 4 KiB table that is never freed.
fn table() -> *mut u64 {
    let layout = Layout::new::<[u8; 4096]>().align_to(4096).unwrap();
    let t = unsafe { alloc_zeroed(layout) } as *mut u64;
    assert!(!t.is_null(), "out of memory for page tables");
    t
}

/// The table referenced by `entry`, created if absent.
unsafe fn next(entry: *mut u64) -> *mut u64 {
    unsafe {
        if *entry & 1 == 0 {
            *entry = phys::of(table()) | PRESENT_WRITE;
        }
        phys::ptr(*entry & ADDRESS)
    }
}

/// Shows what PML4 slot `slot` of the identity map holds in the physical map too (`phys::BASE`): the same tables,
/// so caching and unmapped pages are the same; nothing is executed there.
unsafe fn mirror(root: *mut u64, slot: usize) {
    if (slot as u64) < phys::SPAN >> 39 {
        unsafe { *root.add(256 + slot) = *root.add(slot) | NO_EXECUTE }
    }
}

unsafe fn map(root: *mut u64, start: u64, end: u64, flags: u64) {
    let mut at = start & !(LARGE - 1);
    let end = end.min(LIMIT);
    while at < end {
        let index = |shift: u32| (at >> shift & 511) as usize;
        unsafe {
            let pdpt = next(root.add(index(39)));
            mirror(root, index(39));
            let directory = next(pdpt.add(index(30)));
            let entry = directory.add(index(21));
            *entry = at | PRESENT_WRITE | HUGE | flags;
        }
        at += LARGE;
    }
}

/// Per-CPU part: PAT entry 4 = write combining, the others keep their
/// power-on values.
pub fn init_cpu() {
    // EFER.NXE, for no-execute user pages
    unsafe { asm!("rdmsr", "or eax, 0x800", "wrmsr", in("ecx") 0xC000_0080u32, out("eax") _, out("edx") _) }
    unsafe { asm!("wrmsr", in("ecx") 0x277u32, in("eax") 0x0007_0406u32, in("edx") 0x0007_0401u32) }
}

static TABLES: Lock<()> = Lock::new(());

/// Makes one 4 KiB page of the identity map inaccessible (stack guard).
pub fn unmap_page(address: u64) {
    // Other CPUs keep stale TLB entries: they merely delay the guard there.
    let _tables = TABLES.lock();
    unsafe {
        let root: u64;
        asm!("mov {}, cr3", out(reg) root);
        let index = |shift: u32| (address >> shift & 511) as usize;
        let pdpt = next(phys::ptr::<u64>(root & ADDRESS).add(index(39)));
        let directory = next(pdpt.add(index(30)));
        let entry = directory.add(index(21));
        if *entry & HUGE != 0 {
            // split, keeping address and caching
            let base = *entry & ADDRESS & !(LARGE - 1);
            let flags = *entry & (PRESENT_WRITE | UNCACHED);
            let pages = table();
            for i in 0..512 {
                *pages.add(i) = (base + i as u64 * 4096) | flags;
            }
            *entry = phys::of(pages) | PRESENT_WRITE;
        }
        *next(entry).add(index(12)) = 0;
        asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _); // flush the TLB
    }
}

/// Maps device memory write-combining while the system runs (a display card's memory beyond the firmware's
/// framebuffer). Nothing of it was cached; other CPUs may keep their uncached entries for a while, which is only slow.
pub fn map_write_combining(start: u64, size: u64) {
    let _tables = TABLES.lock();
    // SAFETY: the kernel's tables are active and only changed under TABLES; the range is a device's memory
    unsafe {
        let root: u64;
        asm!("mov {}, cr3", out(reg) root);
        map(phys::ptr(root & ADDRESS), start, start.saturating_add(size), PAT_HUGE);
        asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _);
    }
}

/// Where the pages needed to enter the kernel have a second, supervisor only mapping (the last PML4 slot), which the
/// page tables of 32 bit programs share: a kernel address is found at `alias(address)`.
const ALIAS: u64 = 0xFFFF_FF80_0000_0000;
const NO_EXECUTE: u64 = 1 << 63;

pub fn alias(address: u64) -> u64 {
    ALIAS | phys::virt_to_phys(address)
}

/// Maps the page of `address` (below 512 GiB) at its alias too: code read-only, data without execution.
pub fn alias_page(address: u64, execute: bool) {
    let _tables = TABLES.lock();
    let page = phys::virt_to_phys(address) & ADDRESS;
    let at = alias(page);
    // SAFETY: the kernel's tables are active and only changed under TABLES
    unsafe {
        let root: u64;
        asm!("mov {}, cr3", out(reg) root);
        let index = |shift: u32| (at >> shift & 511) as usize;
        let pdpt = next(phys::ptr::<u64>(root & ADDRESS).add(index(39)));
        let directory = next(pdpt.add(index(30)));
        let table = next(directory.add(index(21)));
        *table.add(index(12)) = page | if execute { 1 } else { PRESENT_WRITE | NO_EXECUTE };
    }
}

/// Builds the tables and switches to them.
/// `map_bytes` is the UEFI memory map.
pub fn init(map_bytes: &[u8], descriptor_size: usize, framebuffer: u64, framebuffer_size: u64) {
    let root = table();
    unsafe {
        map(root, 0, 4 << 30, UNCACHED);
        let descriptors = || {
            map_bytes.chunks_exact(descriptor_size).map(|chunk| {
                let d = (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned();
                let end = d.physical_start.saturating_add(d.pages.saturating_mul(4096));
                (d.kind, d.physical_start, end)
            })
        };
        // loader, boot services, runtime, conventional, ACPI and persistent memory
        let is_ram = |kind: u32| matches!(kind, 1..=7 | 9 | 10 | 14);
        for (kind, start, end) in descriptors() {
            if is_ram(kind) {
                map(root, start, end, 0);
            } else if start >= 4 << 30 {
                map(root, start, end, UNCACHED);
            }
        }
        // 2 MiB pages that are only partly RAM get 4 KiB pages.
        let ram_bytes = |from: u64, to: u64| -> u64 {
            descriptors().filter(|d| is_ram(d.0)).map(|(_, s, e)| e.min(to).saturating_sub(s.max(from))).sum()
        };
        let mut at = 0;
        while at < 4 << 30 {
            let ram = ram_bytes(at, at + LARGE);
            if at == 0 || (ram != 0 && ram != LARGE) {
                let pages = table();
                for i in 0..512 {
                    let page = at + i as u64 * 4096;
                    let cache = if ram_bytes(page, page + 4096) == 4096 { 0 } else { UNCACHED };
                    // page 0 stays absent
                    if page != 0 {
                        *pages.add(i) = page | PRESENT_WRITE | cache;
                    }
                }
                let directory = next(next(root).add((at >> 30) as usize));
                *directory.add((at >> 21 & 511) as usize) = phys::of(pages) | PRESENT_WRITE;
            }
            at += LARGE;
        }
        // 64-bit PCI memory BARs may lie far above RAM. 16 MiB covers the
        // register blocks of the controllers DerpOS drives.
        pci::for_each(|f| {
            let count = if f.read(0x0C) >> 16 & 0x7F == 0 { 6 } else { 2 };
            let mut i = 0;
            while i < count {
                let low = f.read(0x10 + 4 * i);
                let wide = low & 7 == 4;
                if low & 1 == 0 {
                    let high = if wide && i + 1 < count { f.read(0x14 + 4 * i) as u64 } else { 0 };
                    let base = high << 32 | (low & !0xF) as u64;
                    if base >= 4 << 30 {
                        map(root, base, base.saturating_add(16 << 20), UNCACHED);
                    }
                }
                i += if wide { 2 } else { 1 };
            }
        });

        init_cpu();
        map(root, framebuffer, framebuffer.saturating_add(framebuffer_size), PAT_HUGE);
        *root.add(higher::SLOT) = higher::entry();

        asm!("wbinvd", "mov cr3, {}", in(reg) root as u64);
        phys::enable();
    }
}
