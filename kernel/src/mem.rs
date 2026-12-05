//! Kernel heap: first-fit free list over the largest free RAM region.
//! The firmware's identity mapping stays in place, so physical == virtual.

use crate::efi::{CONVENTIONAL_MEMORY, MemoryDescriptor};
use crate::sync::Lock;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

const ALIGN: usize = 16;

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

// Layout of an allocation: [Block header ... padding][usize back pointer][data]
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let align = layout.align().max(ALIGN);
        let mut heap = HEAP.lock();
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
            let block = *(ptr as *const usize).sub(1) as *mut Block;
            let mut heap = HEAP.lock();
            heap.available += (*block).size;
            insert(&mut heap, block);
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

/// `map` is the memory map returned by GetMemoryMap.
pub fn init(map: &[u8], descriptor_size: usize) {
    let (mut best, mut best_len) = (0usize, 0usize);
    for chunk in map.chunks_exact(descriptor_size) {
        let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
        if d.kind != CONVENTIONAL_MEMORY {
            continue;
        }
        let start = (d.physical_start as usize).max(0x10_0000);
        let end = d.physical_start as usize + d.pages as usize * 4096;
        if end > start && end - start > best_len {
            best = start;
            best_len = end - start;
        }
    }
    let mut heap = HEAP.lock();
    heap.total = best_len;
    heap.available = best_len;
    if best_len > 0 {
        let block = best as *mut Block;
        unsafe {
            block.write(Block { size: best_len, next: null_mut() });
            insert(&mut heap, block);
        }
    }
}

/// (free bytes, total bytes)
pub fn stats() -> (usize, usize) {
    let heap = HEAP.lock();
    (heap.available, heap.total)
}
