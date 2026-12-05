//! The kernel's own page tables: an identity map (physical == virtual) of all
//! memory the firmware reported, the first 4 GiB, device registers and the
//! framebuffer, in 2 MiB pages. Page 0 stays unmapped to catch null pointers.
//! Caching of device memory is left to the MTRRs; the framebuffer is mapped
//! write-combining.

use crate::efi::MemoryDescriptor;
use crate::pci;
use alloc::alloc::{Layout, alloc_zeroed};
use core::arch::asm;

const PRESENT_WRITE: u64 = 3;
const HUGE: u64 = 0x80;
const PAT_HUGE: u64 = 1 << 12; // selects PAT entry 4 in a 2 MiB page
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const LARGE: u64 = 2 << 20;
const LIMIT: u64 = 1 << 47;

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
            *entry = table() as u64 | PRESENT_WRITE;
        }
        (*entry & ADDRESS) as *mut u64
    }
}

unsafe fn map(root: *mut u64, start: u64, end: u64, flags: u64) {
    let mut at = start & !(LARGE - 1);
    let end = end.min(LIMIT);
    while at < end {
        let index = |shift: u32| (at >> shift & 511) as usize;
        unsafe {
            let pdpt = next(root.add(index(39)));
            let directory = next(pdpt.add(index(30)));
            let entry = directory.add(index(21));
            // the first 2 MiB use a page table and are set up separately
            if at != 0 {
                *entry = at | PRESENT_WRITE | HUGE | flags;
            }
        }
        at += LARGE;
    }
}

/// Builds the tables and switches to them. `map_bytes` is the UEFI memory map.
pub fn init(map_bytes: &[u8], descriptor_size: usize, framebuffer: u64, framebuffer_size: u64) {
    let root = table();
    unsafe {
        map(root, 0, 4 << 30, 0);
        for chunk in map_bytes.chunks_exact(descriptor_size) {
            let d = (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned();
            let end = d.physical_start.saturating_add(d.pages.saturating_mul(4096));
            map(root, d.physical_start, end, 0);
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
                        map(root, base, base.saturating_add(16 << 20), 0);
                    }
                }
                i += if wide { 2 } else { 1 };
            }
        });

        // PAT entry 4 = write combining; the others keep their power-on values.
        asm!("wrmsr", in("ecx") 0x277u32, in("eax") 0x0007_0406u32, in("edx") 0x0007_0401u32);
        map(root, framebuffer, framebuffer.saturating_add(framebuffer_size), PAT_HUGE);

        // first 2 MiB in 4 KiB pages, page 0 absent
        let low = table();
        for i in 1..512 {
            *low.add(i) = (i as u64 * 4096) | PRESENT_WRITE;
        }
        let directory = next(next(root));
        *directory = low as u64 | PRESENT_WRITE;

        asm!("wbinvd", "mov cr3, {}", in(reg) root as u64);
    }
}
