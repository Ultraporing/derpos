//! The kernel's own page tables: a map of all memory the firmware reported, the first 4 GiB, device registers and the
//! framebuffer, in 2 MiB pages, in the upper half (`phys::BASE`). A second root has the same tables as an identity map
//! (physical == virtual, page 0 unmapped) too: only for the code that needs it, which is the firmware's runtime
//! services, the Linux driver modules and the start of the other CPUs (`task::IdentityMap`). The kernel's root, and
//! so every program's page tables, has nothing in the lower half.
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
use core::sync::atomic::{AtomicU64, Ordering};

const PRESENT_WRITE: u64 = 3;
const HUGE: u64 = 0x80;
const UNCACHED: u64 = 0x18; // PCD | PWT: PAT entry 3
const PAT_HUGE: u64 = 1 << 12; // selects PAT entry 4 in a 2 MiB page
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
/// Selects PAT entry 4 in a 4 KiB page.
#[cfg(feature = "linux-drivers")]
const PAT_SMALL: u64 = 1 << 7;
const LARGE: u64 = 2 << 20;
const LIMIT: u64 = phys::SPAN;
/// The most that is mapped of one BAR: a device that claims more does not get page tables for all of it.
const BAR_LIMIT: u64 = 1 << 40;
/// Where the Linux drivers' `struct page`s lie, in the PML4 slot after the physical map: only the pages of the frames
/// they allocate are backed.
#[cfg(feature = "linux-drivers")]
pub const VMEMMAP: u64 = phys::BASE + phys::SPAN;
/// The window `dk_vmap` maps scattered pages into one piece in: the upper half of the slot of `VMEMMAP`, which every
/// root shares.
#[cfg(feature = "linux-drivers")]
pub const VMAP: u64 = VMEMMAP + (256 << 30);
#[cfg(feature = "linux-drivers")]
const VMAP_END: u64 = VMEMMAP + (512 << 30);
const VMEMMAP_SLOT: usize = ((phys::BASE + phys::SPAN) >> 39 & 511) as usize;
/// PML4 slots of the lower half: the identity map's, and the programs'.
const LOWER_HALF: usize = 256;

// Physical addresses of the two roots; 0 before they exist.
static IDENTITY: AtomicU64 = AtomicU64::new(0);
static KERNEL: AtomicU64 = AtomicU64::new(0);

/// The root that has the identity map beside everything the kernel's has.
pub fn identity_root() -> u64 {
    IDENTITY.load(Ordering::Relaxed)
}

/// Is there nothing at all in the lower half of the tables at `root`?
pub fn lower_half_empty(root: u64) -> bool {
    // SAFETY: a root table, read through the physical map
    (0..LOWER_HALF).all(|slot| unsafe { phys::ptr::<u64>(root).add(slot).read_volatile() } == 0)
}

/// Switches to the kernel's root: from here on no address of the lower half means anything. Once, when the last
/// pointer the boot code took from the identity map (its stack) is out of use.
pub fn drop_identity() {
    let kernel = table();
    // SAFETY: a new table that gets the upper half of the active one, which holds everything the kernel runs on
    unsafe {
        let identity = phys::ptr::<u64>(identity_root());
        core::ptr::copy_nonoverlapping(identity.add(LOWER_HALF), kernel.add(LOWER_HALF), 512 - LOWER_HALF);
        KERNEL.store(phys::of(kernel), Ordering::Relaxed);
        asm!("mov cr3, {}", in(reg) phys::of(kernel));
    }
}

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

/// Makes one 4 KiB page of the physical map (and with it of the identity map) inaccessible (stack guard).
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

/// Maps what is not yet mapped of a device's memory, uncached, while the system runs: a BAR whose size a driver asked
/// for, or an MSI-X table. What is mapped keeps its caching (the framebuffer's).
pub fn map_device(start: u64, size: u64) {
    let _tables = TABLES.lock();
    let end = start.saturating_add(size.min(BAR_LIMIT)).min(LIMIT);
    // SAFETY: the kernel's tables are only changed under TABLES; the range is a device's memory
    unsafe {
        let identity = phys::ptr::<u64>(identity_root());
        for at in (start & !(LARGE - 1)..end).step_by(LARGE as usize) {
            let index = |shift: u32| (at >> shift & 511) as usize;
            let pdpt = next(identity.add(index(39)));
            mirror(identity, index(39));
            let entry = next(pdpt.add(index(30))).add(index(21));
            if *entry == 0 {
                *entry = at | PRESENT_WRITE | HUGE | UNCACHED;
            }
        }
        share_new_slots();
    }
}

/// Puts the PML4 slots of the identity tables that were new into the kernel's root too, and flushes the TLB.
///
/// # Safety
/// TABLES is held.
unsafe fn share_new_slots() {
    // SAFETY: the two roots, whose upper halves agree but for what was just added
    unsafe {
        let identity = phys::ptr::<u64>(identity_root());
        let kernel = phys::ptr::<u64>(KERNEL.load(Ordering::Relaxed));
        core::ptr::copy_nonoverlapping(identity.add(LOWER_HALF), kernel.add(LOWER_HALF), higher::SLOT - LOWER_HALF);
        asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _);
    }
}

/// Maps device memory write-combining while the system runs (a display card's memory beyond the firmware's
/// framebuffer). Nothing of it was cached; other CPUs may keep their uncached entries for a while, which is only slow.
pub fn map_write_combining(start: u64, size: u64) {
    let _tables = TABLES.lock();
    // SAFETY: the kernel's tables are only changed under TABLES; the range is a device's memory
    unsafe {
        let identity = phys::ptr::<u64>(identity_root());
        map(identity, start, start.saturating_add(size), PAT_HUGE);
        share_new_slots();
    }
}

/// The page table bits of the caching a Linux driver asks for (`LX_WRITE_BACK`, `LX_WRITE_COMBINE`, `LX_UNCACHED`),
/// for a 4 KiB page.
#[cfg(feature = "linux-drivers")]
pub fn caching_bits(mode: u64) -> u64 {
    match mode {
        1 => PAT_SMALL,
        2 => UNCACHED,
        _ => 0,
    }
}

/// How the physical and the identity map reach `[start, start + size)` from now on (`caching_bits`). 2 MiB pages the
/// range covers in part are split. What was not mapped is a device's and gets mapped. False if there is no memory for
/// the tables or the range is beyond the map.
#[cfg(feature = "linux-drivers")]
pub fn set_caching(start: u64, size: u64, mode: u64) -> bool {
    let Some(end) = start.checked_add(size).filter(|&e| size != 0 && size <= BAR_LIMIT && e <= LIMIT) else {
        return false;
    };
    let small = caching_bits(mode);
    let large = if mode == 1 { PAT_HUGE } else { small };
    {
        let _tables = TABLES.lock();
        // one table for each 2 MiB at most, and those above
        if crate::mem::spare() < ((size >> 21) as usize + 8) * 4096 {
            return false;
        }
        let identity = phys::ptr::<u64>(identity_root());
        let mut at = start & !4095;
        while at < end {
            let index = |shift: u32| (at >> shift & 511) as usize;
            let next_large = (at | (LARGE - 1)) + 1;
            let whole = at % LARGE == 0 && next_large <= end;
            // SAFETY: the kernel's tables are only changed under TABLES; a split keeps what the large page said
            unsafe {
                let pdpt = next(identity.add(index(39)));
                mirror(identity, index(39));
                let entry = next(pdpt.add(index(30))).add(index(21));
                if whole && (*entry == 0 || *entry & HUGE != 0) {
                    *entry = at | PRESENT_WRITE | HUGE | large;
                    at = next_large;
                    continue;
                }
                if *entry == 0 || *entry & HUGE != 0 {
                    let was = *entry;
                    let base = at & !(LARGE - 1);
                    let flags = if was == 0 {
                        UNCACHED
                    } else {
                        was & UNCACHED | if was & PAT_HUGE != 0 { PAT_SMALL } else { 0 }
                    };
                    let pages = table();
                    for i in 0..512 {
                        *pages.add(i) = (base + i as u64 * 4096) | PRESENT_WRITE | flags;
                    }
                    *entry = phys::of(pages) | PRESENT_WRITE;
                }
                *next(entry).add(index(12)) = at | PRESENT_WRITE | small;
            }
            at += 4096;
        }
        // SAFETY: TABLES is held
        unsafe { share_new_slots() };
    }
    let all_answered = crate::cpu::tlb::shootdown();
    // lines that were cached write-back must not be written over what is written past the caches from now on
    if mode != 0 && start < crate::mem::ram_end() {
        for line in (start & !63..end.min(crate::mem::ram_end())).step_by(64) {
            // SAFETY: clflush of a mapped address changes no value
            unsafe { asm!("clflush [{}]", in(reg) phys::phys_to_virt(line)) }
        }
    }
    all_answered
}

/// Backs `[from, to)` of the `VMEMMAP` area with zeroed memory where it is not yet; false if there is none left.
#[cfg(feature = "linux-drivers")]
pub fn back_vmemmap(from: u64, to: u64) -> bool {
    let _tables = TABLES.lock();
    let root = phys::ptr::<u64>(KERNEL.load(Ordering::Relaxed));
    for page in (from & !4095..to).step_by(4096) {
        // the tables on the way must not fail
        if crate::mem::spare() < 4 * 4096 {
            return false;
        }
        // SAFETY: the kernel's tables are only changed under TABLES; the slot is in every root
        unsafe {
            let entry = leaf(root, page);
            if *entry == 0 {
                let Some(frame) = crate::mem::alloc_frame() else { return false };
                *entry = frame | PRESENT_WRITE | NO_EXECUTE;
            }
        }
    }
    true
}

/// Maps the pages at the physical addresses `pages` one behind another in the `VMAP` window and returns where, with an
/// unmapped page behind them. The window's addresses are not used twice, so that no CPU can reach a page through an
/// entry it still has in its TLB from an earlier mapping.
#[cfg(feature = "linux-drivers")]
pub fn map_window(pages: &[u64]) -> Option<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(VMAP);
    let _tables = TABLES.lock();
    let length = (pages.len() as u64).checked_add(1)?.checked_mul(4096)?;
    let start = NEXT.load(Ordering::Relaxed);
    let end = start.checked_add(length).filter(|&end| end <= VMAP_END)?;
    // the tables on the way must not fail: one page per 2 MiB and two above them
    if crate::mem::spare() < (length >> 21) as usize * 4096 + 4 * 4096 {
        return None;
    }
    NEXT.store(end, Ordering::Relaxed);
    let root = phys::ptr::<u64>(KERNEL.load(Ordering::Relaxed));
    for (n, &page) in pages.iter().enumerate() {
        // SAFETY: the kernel's tables are only changed under TABLES; the slot is in every root
        let bits = PRESENT_WRITE | NO_EXECUTE | caching_bits(page & 3);
        unsafe { *leaf(root, start + n as u64 * 4096) = (page & ADDRESS) | bits };
    }
    Some(start)
}

/// Takes `count` pages at `start` out of the `VMAP` window again. Other CPUs may keep their entries for a while; the
/// addresses are not handed out again.
#[cfg(feature = "linux-drivers")]
pub fn unmap_window(start: u64, count: u64) {
    let _tables = TABLES.lock();
    let root = phys::ptr::<u64>(KERNEL.load(Ordering::Relaxed));
    for n in 0..count.min((VMAP_END - VMAP) / 4096) {
        let Some(at) = start.checked_add(n * 4096).filter(|at| (VMAP..VMAP_END).contains(at)) else { return };
        // SAFETY: as in `map_window`
        unsafe {
            *leaf(root, at) = 0;
            asm!("invlpg [{}]", in(reg) at);
        }
    }
}

/// Is the page of the physical address `at` in the physical map? For `limits`.
pub fn is_mapped(at: u64) -> bool {
    let address = phys::phys_to_virt(at);
    let mut entry = KERNEL.load(Ordering::Relaxed);
    for shift in [39, 30, 21, 12] {
        // SAFETY: the kernel's tables, read through the physical map
        entry = unsafe { phys::ptr::<u64>(entry & ADDRESS).add((address >> shift & 511) as usize).read_volatile() };
        if entry & 1 == 0 {
            return false;
        }
        if shift <= 30 && entry & HUGE != 0 {
            return true;
        }
    }
    true
}

/// Where the pages needed to enter the kernel have a second, supervisor only mapping (the last PML4 slot), which the
/// page tables of 32 bit programs share: a kernel address is found at `alias(address)`.
const ALIAS: u64 = 0xFFFF_FF80_0000_0000;
const ALIAS_SLOT: usize = (ALIAS >> 39 & 511) as usize;
const NO_EXECUTE: u64 = 1 << 63;

pub fn alias(address: u64) -> u64 {
    ALIAS | phys::virt_to_phys(address)
}

/// The entry of the 4 KiB page at `at` in the tables of `root`, created if absent.
unsafe fn leaf(root: *mut u64, at: u64) -> *mut u64 {
    let index = |shift: u32| (at >> shift & 511) as usize;
    // SAFETY: tables that the caller may change
    unsafe {
        let pdpt = next(root.add(index(39)));
        let directory = next(pdpt.add(index(30)));
        next(directory.add(index(21))).add(index(12))
    }
}

/// The window on the kernel's image as it stays: each section in 4 KiB pages with its own rights, nothing else.
unsafe fn map_image(root: *mut u64) {
    higher::parts(|part| {
        let write = if part.writable { PRESENT_WRITE } else { 1 };
        let flags = write | if part.executable { 0 } else { NO_EXECUTE };
        for page in (part.physical..part.physical + part.length).step_by(4096) {
            // SAFETY: the caller's tables
            unsafe { *leaf(root, higher::WINDOW + page) = page | flags }
        }
    });
}

/// For the `security` command: the window on the image has 4 KiB pages only, none both writable and executable.
pub fn image_is_protected(root: u64) -> bool {
    fn walk(table: u64, level: u32) -> bool {
        (0..512).all(|i| {
            // SAFETY: a table of the kernel's own, read through the physical map
            let entry = unsafe { phys::ptr::<u64>(table).add(i).read_volatile() };
            match level {
                _ if entry & 1 == 0 => true,
                0 => entry & 2 == 0 || entry & NO_EXECUTE != 0,
                _ => entry & HUGE == 0 && walk(entry & ADDRESS, level - 1),
            }
        })
    }
    // SAFETY: as above
    let entry = unsafe { phys::ptr::<u64>(root).add(higher::SLOT).read_volatile() };
    entry & 1 != 0 && walk(entry & ADDRESS, 2)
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
        *leaf(phys::ptr(root & ADDRESS), at) = page | if execute { 1 } else { PRESENT_WRITE | NO_EXECUTE };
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
        // 64-bit PCI memory BARs may lie far above RAM. Their first 16 MiB cover the register blocks of the
        // controllers DerpOS drives; then each is mapped whole, however large (those below 4 GiB are mapped already).
        // Display cards follow when their driver asks for the size (`map_device`).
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
        pci::size_at_boot(|start, size| {
            if start >= 4 << 30 {
                map(root, start, start.saturating_add(size.min(BAR_LIMIT)), UNCACHED);
            }
        });

        init_cpu();
        map(root, framebuffer, framebuffer.saturating_add(framebuffer_size), PAT_HUGE);
        map_image(root);
        next(root.add(VMEMMAP_SLOT)); // exists before the kernel's root is copied, as this one:
        next(root.add(ALIAS_SLOT)); // exists before the kernel's root is copied from this one
        IDENTITY.store(root as u64, Ordering::Relaxed);

        asm!("wbinvd", "mov cr3, {}", in(reg) root as u64);
        phys::enable();
    }
}
