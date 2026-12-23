//! Kernel heap: free list over all usable RAM (first fit; large blocks from the top), reached through phys.rs: its
//! pointers are in the upper half, a device needs `phys::of` of them.

use crate::efi::{CONVENTIONAL_MEMORY, MemoryDescriptor};
use crate::phys;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

const ALIGN: usize = 16;
/// Allocations from here up (guest memory, large files) are taken from the top of the heap and everything else from
/// the bottom: what stays allocated after a large block was made never ends up behind it, where it would split the
/// free memory and keep the next one of that size from fitting.
const LARGE: usize = 16 << 20;
/// Large blocks stay below this physical address while they fit there (controllers with 32 bit addresses only).
const DMA32: u64 = 1 << 32;

struct Block {
    size: usize, // whole block, including this header
    next: *mut Block,
}

struct Heap {
    free: *mut Block, // sorted by address
    total: usize,
    available: usize,
}

unsafe impl Send for Heap {}

static HEAP: Lock<Heap> = Lock::new(Heap { free: null_mut(), total: 0, available: 0 });

struct Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// Carves an allocation of `layout` from the end of the highest free block below `DMA32` that has room; null if
/// none has (the caller then takes the lowest one that does). The result is laid out as that of `alloc`.
unsafe fn alloc_top(heap: &mut Heap, layout: Layout) -> *mut u8 {
    let align = layout.align().max(ALIGN);
    let mut found: Option<(*mut *mut Block, usize)> = None;
    let mut link: *mut *mut Block = &mut heap.free;
    // SAFETY: the links and blocks of the free list, under the heap lock
    unsafe {
        while !(*link).is_null() {
            let block = *link;
            let start = block as usize;
            // only the part below 4 GiB of a block that reaches over it
            let over = (phys::of(start as *const u8) + (*block).size as u64).saturating_sub(DMA32) as usize;
            if let Some(top) = (start + (*block).size).checked_sub(over).and_then(|end| end.checked_sub(layout.size()))
            {
                let data = top & !(align - 1);
                if data >= start + size_of::<Block>() {
                    found = Some((link, data));
                }
            }
            link = &mut (*block).next;
        }
        let Some((link, data)) = found else { return null_mut() };
        let block = *link;
        let (start, limit) = (block as usize, block as usize + (*block).size);
        // what alignment leaves over behind the data stays free
        let mut end = (data + layout.size() + ALIGN - 1) & !(ALIGN - 1);
        let behind = (limit.saturating_sub(end) >= 64).then_some(end as *mut Block);
        end = if behind.is_some() { end } else { limit };
        let mut own = data - size_of::<Block>();
        if own - start >= 64 {
            (*block).size = own - start;
            if let Some(tail) = behind {
                tail.write(Block { size: limit - end, next: (*block).next });
                (*block).next = tail;
            }
        } else {
            own = start;
            match behind {
                Some(tail) => {
                    tail.write(Block { size: limit - end, next: (*block).next });
                    *link = tail;
                }
                None => *link = (*block).next,
            }
        }
        (*(own as *mut Block)).size = end - own;
        heap.available -= end - own;
        ((data - size_of::<usize>()) as *mut usize).write(own);
        data as *mut u8
    }
}

// Layout of an allocation: [Block header ... padding][usize back pointer][data]
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let align = layout.align().max(ALIGN);
        let mut heap = HEAP.lock();
        if layout.size() >= LARGE {
            // SAFETY: the heap is locked
            let top = unsafe { alloc_top(&mut heap, layout) };
            if !top.is_null() {
                return top;
            }
        }
        let mut link: *mut *mut Block = &mut heap.free;
        unsafe {
            while !(*link).is_null() {
                let block = *link;
                let start = block as usize;
                let data = (start + size_of::<Block>() + align - 1) & !(align - 1);
                let Some(end) = data.checked_add(layout.size()).and_then(|e| e.checked_add(ALIGN - 1)) else {
                    break;
                };
                let end = end & !(ALIGN - 1);
                if end <= start + (*block).size {
                    let rest = start + (*block).size - end;
                    if rest >= 64 {
                        let tail = end as *mut Block;
                        tail.write(Block { size: rest, next: (*block).next });
                        *link = tail;
                        (*block).size = end - start;
                    } else {
                        *link = (*block).next;
                    }
                    heap.available -= (*block).size;
                    ((data - size_of::<usize>()) as *mut usize).write(start);
                    return data as *mut u8;
                }
                link = &mut (*block).next;
            }
        }
        null_mut()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        unsafe {
            // memory handed out before `rebase` remembers its block in the identity map
            let block = high(*(ptr as *const usize).sub(1) as *mut Block);
            let mut heap = HEAP.lock();
            heap.available += (*block).size;
            insert(&mut heap, block);
        }
    }
}

/// The same block where the heap is used now; before the physical map exists, unchanged.
fn high(block: *mut Block) -> *mut Block {
    if block.is_null() { block } else { phys::ptr(phys::of(block)) }
}

/// Moves the heap set up in the identity map to the physical map. Once, after `paging::init`, before other CPUs run.
pub fn rebase() {
    use core::sync::atomic::Ordering::Relaxed;
    let mut heap = HEAP.lock();
    heap.free = high(heap.free);
    let mut at = heap.free;
    while !at.is_null() {
        // SAFETY: the blocks of the free list, which the physical map shows too
        unsafe {
            (*at).next = high((*at).next);
            at = (*at).next;
        }
    }
    for region in &REGIONS[..REGION_COUNT.load(Relaxed)] {
        for end in region {
            end.store(phys::phys_to_virt(phys::virt_to_phys(end.load(Relaxed))), Relaxed);
        }
    }
}

/// Inserts a block in address order and merges it with its neighbours.
unsafe fn insert(heap: &mut Heap, block: *mut Block) {
    unsafe {
        let mut previous: *mut Block = null_mut();
        let mut next = heap.free;
        while !next.is_null() && next < block {
            previous = next;
            next = (*next).next;
        }
        (*block).next = next;
        if !next.is_null() && block as usize + (*block).size == next as usize {
            (*block).size += (*next).size;
            (*block).next = (*next).next;
        }
        if previous.is_null() {
            heap.free = block;
        } else if previous as usize + (*previous).size == block as usize {
            (*previous).size += (*block).size;
            (*previous).next = (*block).next;
        } else {
            (*previous).next = block;
        }
    }
}

const BOOT_SERVICES_CODE: u32 = 3;
const BOOT_SERVICES_DATA: u32 = 4;
const ACPI_RECLAIM: u32 = 9;
const ACPI_NVS: u32 = 10;

/// Programs that are not position independent (ELF type EXEC) are linked to
/// addresses from `LOW_START` up. Their pages replace the identity mapping of the same
/// addresses in their own page tables, so the kernel must never use the RAM that
/// lies there: it is kept out of the heap. The range ends at the first 2 MiB slot the
/// firmware uses (at most `LOW_LIMIT`) and must be at least 4 MiB. ACPI memory does
/// not end it: the kernel reads it through the physical map, not at these addresses.
pub const LOW_START: u64 = 0x20_0000;
const LOW_LIMIT: u64 = 0x200_0000;
static LOW_END: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

static MAP: Lock<Vec<(u32, u64, u64)>> = Lock::new(Vec::new());

/// The firmware's memory map from boot, one line per region, for `memmap`.
pub fn map_lines() -> Vec<alloc::string::String> {
    let names = [
        "reserved",
        "loader code",
        "loader data",
        "boot code",
        "boot data",
        "runtime code",
        "runtime data",
        "free",
        "unusable",
        "ACPI",
        "ACPI NVS",
        "MMIO",
        "MMIO ports",
        "PAL",
    ];
    MAP.lock()
        .iter()
        .map(|&(kind, start, pages)| {
            alloc::format!(
                "{start:#012x} {:>8} KiB  {}",
                pages * 4,
                names.get(kind as usize).copied().unwrap_or("other")
            )
        })
        .collect()
}

/// End of the range kept free for programs that are not position independent (0: none).
pub fn low_end() -> u64 {
    LOW_END.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn low_reserved() -> bool {
    low_end() != 0
}

/// How far does free memory (no firmware data, loaded image or device) reach from `LOW_START`?
fn low_range_end(map: &[u8], descriptor_size: usize) -> u64 {
    let free = |from: u64, to: u64| {
        let mut covered = 0;
        for chunk in map.chunks_exact(descriptor_size) {
            let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
            let (start, end) = (d.physical_start.max(from), (d.physical_start + d.pages * 4096).min(to));
            if start < end {
                let usable = [CONVENTIONAL_MEMORY, BOOT_SERVICES_CODE, BOOT_SERVICES_DATA, ACPI_RECLAIM, ACPI_NVS];
                if !usable.contains(&d.kind) {
                    return false;
                }
                covered += end - start;
            }
        }
        covered == to - from
    };
    let mut end = LOW_START;
    while end < LOW_LIMIT && free(end, end + (2 << 20)) {
        end += 2 << 20;
    }
    if end - LOW_START >= 4 << 20 { end } else { 0 }
}

const MAX_REGIONS: usize = 256;
/// The heap's regions (start, end), written only while the heap is set up; read without a lock.
static REGIONS: [[core::sync::atomic::AtomicU64; 2]; MAX_REGIONS] =
    [const { [core::sync::atomic::AtomicU64::new(0), core::sync::atomic::AtomicU64::new(0)] }; MAX_REGIONS];
static REGION_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn record_region(start: usize, end: usize) {
    use core::sync::atomic::Ordering::{Relaxed, Release};
    let n = REGION_COUNT.load(Relaxed);
    if n < MAX_REGIONS {
        REGIONS[n][0].store(start as u64, Relaxed);
        REGIONS[n][1].store(end as u64, Relaxed);
        REGION_COUNT.store(n + 1, Release);
    }
}

/// Does `[address, address + len)` lie wholly in heap memory? Such memory is physically contiguous and in every
/// address space, so `phys::virt_to_phys` of it is what a device needs for DMA. A buffer that is not in the heap (a
/// program's memory) gives false.
pub fn is_heap(address: u64, len: usize) -> bool {
    use core::sync::atomic::Ordering::{Acquire, Relaxed};
    let Some(end) = address.checked_add(len as u64) else { return false };
    let regions = &REGIONS[..REGION_COUNT.load(Acquire)];
    let mut at = address;
    // regions that touch each other may hold one allocation together (the free list merges them)
    while at < end {
        let Some(r) = regions.iter().find(|r| r[0].load(Relaxed) <= at && at < r[1].load(Relaxed)) else {
            return false;
        };
        at = r[1].load(Relaxed);
    }
    len > 0
}

/// Adds every region of the given types above 1 MiB to the heap.
fn add_regions(map: &[u8], descriptor_size: usize, kinds: &[u32]) {
    let mut heap = HEAP.lock();
    for chunk in map.chunks_exact(descriptor_size) {
        let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
        if !kinds.contains(&d.kind) {
            continue;
        }
        let start = (d.physical_start as usize).max(0x10_0000);
        let end = d.physical_start as usize + d.pages as usize * 4096;
        // without the range that non-PIE programs use
        let (low_start, low_end) = (LOW_START as usize, self::low_end() as usize);
        let pieces = if low_reserved() {
            [(start, end.min(low_start)), (start.max(low_end), end)]
        } else {
            [(start, end), (0, 0)]
        };
        for (start, end) in pieces {
            if end > start {
                let len = end - start;
                let start = phys::phys_to_virt(start as u64) as usize;
                record_region(start, start + len);
                let block = start as *mut Block;
                unsafe {
                    block.write(Block { size: len, next: null_mut() });
                    insert(&mut heap, block);
                }
                heap.total += len;
                heap.available += len;
            }
        }
    }
}

/// `map` is the memory map returned by GetMemoryMap. Only free memory is used:
/// the firmware's stack and page tables are still live in boot services memory.
pub fn init(map: &[u8], descriptor_size: usize) {
    LOW_END.store(low_range_end(map, descriptor_size), core::sync::atomic::Ordering::Relaxed);
    add_regions(map, descriptor_size, &[CONVENTIONAL_MEMORY]);
}

/// Call once the kernel runs on its own stack and page tables.
pub fn reclaim_boot_services(map: &[u8], descriptor_size: usize) {
    let mut regions = Vec::new();
    for chunk in map.chunks_exact(descriptor_size) {
        let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
        regions.push((d.kind, d.physical_start, d.pages));
    }
    *MAP.lock() = regions;
    add_regions(map, descriptor_size, &[BOOT_SERVICES_CODE, BOOT_SERVICES_DATA]);
}

const FRAME: Layout = match Layout::from_size_align(4096, 4096) {
    Ok(layout) => layout,
    Err(_) => panic!("frame layout"),
};

/// A zeroed 4 KiB frame for page tables and programs, as its physical address (`phys::ptr` to reach it).
pub fn alloc_frame() -> Option<u64> {
    // SAFETY: the layout is not empty
    let at = unsafe { alloc::alloc::alloc_zeroed(FRAME) };
    (!at.is_null()).then(|| phys::of(at))
}

/// # Safety
/// `frame` came from `alloc_frame`, is not freed yet and no CPU has a translation that reaches it for a program.
pub unsafe fn free_frame(frame: u64) {
    unsafe { alloc::alloc::dealloc(phys::ptr(frame), FRAME) }
}

/// The biggest file a driver reads whole: a quarter of the memory, between 32 and 512 MiB (a Windows registry hive
/// is up to some hundred MiB, a VM disk is not read whole).
pub fn file_limit() -> u64 {
    ((stats().1 / 4) as u64).clamp(32 << 20, 512 << 20)
}

/// What programs cannot take: the kernel's own allocations have no way to fail gracefully.
pub const KERNEL_RESERVE: usize = 32 * 1024 * 1024;

/// The free bytes above the kernel's reserve: what a program may ask for.
pub fn spare() -> usize {
    stats().0.saturating_sub(KERNEL_RESERVE)
}

/// (free bytes, total bytes)
pub fn stats() -> (usize, usize) {
    let heap = HEAP.lock();
    (heap.available, heap.total)
}
