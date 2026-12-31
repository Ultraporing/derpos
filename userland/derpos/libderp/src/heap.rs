//! The memory of `Box`, `Vec` and `String`. Blocks up to 32 KiB have a power of two size and a free list each, cut
//! from mapped chunks; larger ones are mapped and unmapped on their own.

use crate::sys::{self, number};
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

const PAGE: usize = 4096;
const CHUNK: usize = 64 * 1024;
/// Block sizes are `1 << 4 ..= 1 << 15`.
const SMALL_MAX: usize = 32 * 1024;
const CLASSES: usize = 12;

fn map(length: usize) -> *mut u8 {
    let request = [0, length as u64, 3, 0x22, u64::MAX, 0]; // read, write; private, anonymous
    sys::check(number::MMAP, request).map_or(null_mut(), |address| address as *mut u8)
}

struct Heap {
    locked: AtomicBool,
    free: core::cell::UnsafeCell<[*mut u8; CLASSES]>,
}

// SAFETY: `free` is only touched while `locked` is held.
unsafe impl Sync for Heap {}

/// The size of the block for this layout, `None` for a large one.
fn class(layout: Layout) -> Option<usize> {
    let size = layout.size().max(layout.align()).max(16);
    (size <= SMALL_MAX).then(|| size.next_power_of_two())
}

impl Heap {
    fn with<T>(&self, action: impl FnOnce(&mut [*mut u8; CLASSES]) -> T) -> T {
        while self.locked.swap(true, Ordering::Acquire) {
            crate::thread::yield_now();
        }
        // SAFETY: the lock is held.
        let result = action(unsafe { &mut *self.free.get() });
        self.locked.store(false, Ordering::Release);
        result
    }
}

// SAFETY: blocks do not overlap, are aligned to their size (at most a page) and live until freed.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > PAGE {
            return null_mut();
        }
        let Some(size) = class(layout) else {
            return layout.size().checked_next_multiple_of(PAGE).map_or(null_mut(), map);
        };
        let index = size.trailing_zeros() as usize - 4;
        self.with(|free| {
            if free[index].is_null() {
                let chunk = map(CHUNK);
                if chunk.is_null() {
                    return chunk;
                }
                for offset in (0..CHUNK).step_by(size) {
                    // SAFETY: inside the chunk, which nothing else uses.
                    unsafe {
                        let block = chunk.add(offset);
                        block.cast::<*mut u8>().write(free[index]);
                        free[index] = block;
                    }
                }
            }
            let block = free[index];
            // SAFETY: a free block holds the next one.
            free[index] = unsafe { block.cast::<*mut u8>().read() };
            block
        })
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let Some(size) = class(layout) else {
            let length = layout.size().next_multiple_of(PAGE) as u64;
            sys::call(number::MUNMAP, [block as u64, length, 0, 0, 0, 0]);
            return;
        };
        let index = size.trailing_zeros() as usize - 4;
        self.with(|free| {
            // SAFETY: the block is ours again.
            unsafe { block.cast::<*mut u8>().write(free[index]) };
            free[index] = block;
        });
    }
}

#[global_allocator]
static HEAP: Heap = Heap { locked: AtomicBool::new(false), free: core::cell::UnsafeCell::new([null_mut(); CLASSES]) };
