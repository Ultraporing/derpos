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
/// What an allocation from the bottom must leave in front of its data (alignment) to stay free. Smaller rests remain
/// part of the block: as free pieces they would lengthen the list and draw small allocations in between stacks and
/// page tables (guests ran several times slower).
const FRONT: usize = 64 << 10;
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

/// Takes the allocation whose data starts at `data` out of the free block `*link`, which has room for it. What lies
/// behind the data stays free, and what lies in front of its header if it is at least `front` bytes.
///
/// # Safety
/// The heap is locked, `link` is a link of its free list and the block holds header, back pointer and data.
unsafe fn carve(heap: &mut Heap, link: *mut *mut Block, data: usize, bytes: usize, front: usize) -> *mut u8 {
    // SAFETY: the caller's promise
    unsafe {
        let block = *link;
        let (start, limit) = (block as usize, block as usize + (*block).size);
        // what alignment leaves over behind the data stays free
        let mut end = (data + bytes + ALIGN - 1) & !(ALIGN - 1);
        let behind = (limit.saturating_sub(end) >= 64).then_some(end as *mut Block);
        end = if behind.is_some() { end } else { limit };
        let mut own = data - size_of::<Block>();
        if own - start >= front {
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

/// The lowest allocation of `layout` whose memory lies below the physical address `limit`.
unsafe fn alloc_bottom(heap: &mut Heap, layout: Layout, limit: u64) -> *mut u8 {
    let align = layout.align().max(ALIGN);
    let mut link: *mut *mut Block = &mut heap.free;
    // SAFETY: the links and blocks of the free list, under the heap lock
    unsafe {
        while !(*link).is_null() {
            let block = *link;
            let start = block as usize;
            let data = (start + size_of::<Block>() + align - 1) & !(align - 1);
            let Some(end) = data.checked_add(layout.size()).and_then(|e| e.checked_add(ALIGN - 1)) else {
                break;
            };
            if phys::of(data as *const u8).saturating_add(layout.size() as u64) > limit {
                break; // the list is sorted by address: all that follows lies higher
            }
            if end & !(ALIGN - 1) <= start + (*block).size {
                return carve(heap, link, data, layout.size(), FRONT);
            }
            link = &mut (*block).next;
        }
    }
    null_mut()
}

/// Zeroed memory below the physical address `limit`, for devices that cannot address all of it; contiguous, as all of
/// the heap is. Freed with `alloc::alloc::dealloc` and the same layout.
pub fn alloc_below(layout: Layout, limit: u64) -> *mut u8 {
    // SAFETY: the heap is locked for the call
    let memory = unsafe { alloc_bottom(&mut HEAP.lock(), layout, limit) };
    if !memory.is_null() {
        // SAFETY: `layout.size()` bytes were just taken from the heap
        unsafe { memory.write_bytes(0, layout.size()) }
    }
    memory
}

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
        carve(heap, link, data, layout.size(), 64)
    }
}

// Layout of an allocation: [Block header ... padding][usize back pointer][data]
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut heap = HEAP.lock();
        if layout.size() >= LARGE {
            // SAFETY: the heap is locked
            let top = unsafe { alloc_top(&mut heap, layout) };
            if !top.is_null() {
                return top;
            }
        }
        // SAFETY: the heap is locked
        unsafe { alloc_bottom(&mut heap, layout, u64::MAX) }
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

/// There is memory above 4 GiB.
static HIGH: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

const BOOT_SERVICES_CODE: u32 = 3;
const BOOT_SERVICES_DATA: u32 = 4;

static MAP: Lock<Vec<(u32, u64, u64)>> = Lock::new(Vec::new());

/// One past the highest byte of RAM, as the firmware's memory map has it.
#[cfg(feature = "linux-drivers")]
pub fn ram_end() -> u64 {
    // loader, boot services, runtime, free, ACPI and persistent memory
    let ram = |kind: u32| matches!(kind, 1..=7 | 9 | 10 | 14);
    MAP.lock().iter().filter(|r| ram(r.0)).map(|&(_, start, pages)| start + pages * 4096).max().unwrap_or(0)
}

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

const MAX_REGIONS: usize = 1024;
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
        if end > start {
            let len = end - start;
            let start = phys::phys_to_virt(start as u64) as usize;
            record_region(start, start + len);
            if d.physical_start + d.pages * 4096 > DMA32 {
                HIGH.store(true, core::sync::atomic::Ordering::Relaxed);
            }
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

/// `map` is the memory map returned by GetMemoryMap. Only free memory is used:
/// the firmware's stack and page tables are still live in boot services memory.
pub fn init(map: &[u8], descriptor_size: usize) {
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

const FRAME: usize = 4096;

/// A zeroed 4 KiB frame for page tables and programs, as its physical address (`phys::ptr` to reach it). Frames have
/// no header: a header in front of each would take a second page for every page. A frame is cut from the end of the
/// first free block above 4 GiB that holds one, else of the first one at all: what lies below stays for the devices
/// that reach no further.
pub fn alloc_frame() -> Option<u64> {
    let mut heap = HEAP.lock();
    if HIGH.load(core::sync::atomic::Ordering::Relaxed) {
        // SAFETY: the heap is locked
        if let Some(page) = unsafe { take_frame(&mut heap, DMA32) } {
            drop(heap);
            return Some(zeroed_frame(page));
        }
    }
    // SAFETY: the heap is locked
    let page = unsafe { take_frame(&mut heap, 0) }?;
    drop(heap);
    Some(zeroed_frame(page))
}

fn zeroed_frame(page: usize) -> u64 {
    // SAFETY: a frame just taken from the heap
    unsafe { (page as *mut u8).write_bytes(0, FRAME) };
    phys::of(page as *const u8)
}

/// Takes a frame at or above the physical address `from` out of the free list.
///
/// # Safety
/// The heap is locked.
unsafe fn take_frame(heap: &mut Heap, from: u64) -> Option<usize> {
    let mut link: *mut *mut Block = &mut heap.free;
    // SAFETY: the links and blocks of the free list, under the heap lock
    unsafe {
        while !(*link).is_null() {
            let block = *link;
            let (start, end) = (block as usize, block as usize + (*block).size);
            let page = end.saturating_sub(FRAME) & !(FRAME - 1);
            if page >= start && page + FRAME <= end && (from == 0 || phys::of(page as *const u8) >= from) {
                if end > page + FRAME {
                    let tail = (page + FRAME) as *mut Block;
                    tail.write(Block { size: end - page - FRAME, next: (*block).next });
                    (*block).next = tail;
                }
                if page == start {
                    *link = (*block).next;
                } else {
                    (*block).size = page - start;
                }
                heap.available -= FRAME;
                return Some(page);
            }
            link = &mut (*block).next;
        }
    }
    None
}

/// # Safety
/// `frame` came from `alloc_frame`, is not freed yet and no CPU has a translation that reaches it for a program.
pub unsafe fn free_frame(frame: u64) {
    // a driver still reaches it: it comes back when the driver lets go (lx/nv.rs)
    #[cfg(feature = "linux-drivers")]
    if crate::lx::nv::keeps(frame) {
        return;
    }
    let block = phys::ptr::<Block>(frame);
    let mut heap = HEAP.lock();
    heap.available += FRAME;
    // SAFETY: the caller's frame is unused memory of the heap
    unsafe {
        block.write(Block { size: FRAME, next: null_mut() });
        insert(&mut heap, block);
    }
}

/// The biggest file a driver reads whole: a quarter of the memory, at least 32 MiB.
pub fn file_limit() -> u64 {
    ((stats().1 / 4) as u64).max(32 << 20)
}

/// The free bytes above the kernel's reserve: what a program may ask for.
pub fn spare() -> usize {
    let (free, total) = stats();
    free.saturating_sub(crate::limits::reserve_of(total))
}

/// A zeroed buffer of a size that a program or a file names: an error, not a panic, when it would eat into the
/// kernel's reserve or no block of that size is free.
pub fn file_buffer(length: usize) -> Result<Vec<u8>, &'static str> {
    const FULL: &str = "out of memory";
    let mut buffer = Vec::new();
    if length > spare() || buffer.try_reserve_exact(length).is_err() {
        return Err(FULL);
    }
    buffer.resize(length, 0);
    Ok(buffer)
}

/// `bytes` copied into such a buffer.
pub fn copy(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut buffer = file_buffer(bytes.len())?;
    buffer.copy_from_slice(bytes);
    Ok(buffer)
}

/// (free bytes, total bytes)
pub fn stats() -> (usize, usize) {
    let heap = HEAP.lock();
    (heap.available, heap.total)
}
