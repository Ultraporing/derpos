//! The page allocator of the Linux drivers (`alloc_pages`): contiguous blocks from the kernel's heap, as large as
//! Linux's (order 10), as many as the RAM holds. Their `struct page`s lie in `paging::VMEMMAP`, indexed by frame number
//! as Linux's vmemmap is, and are backed only where frames were handed out. The counting of references is the emulation
//! layer's (lx/emul/page.c); the kernel knows which blocks are live.

use crate::sync::Lock;
use crate::{mem, paging, phys};
use alloc::alloc::{Layout, dealloc};
use alloc::collections::BTreeMap;

/// `MAX_PAGE_ORDER` of Linux on x86.
const MAX_ORDER: u32 = 10;
const PAGE: u64 = 4096;

/// `vmap`: the `count` pages whose physical addresses the layer lists, one behind another for the kernel; 0 if
/// there is no memory for that.
pub(super) extern "sysv64" fn dk_vmap(pages: *const u64, count: usize) -> u64 {
    if pages.is_null() || count == 0 || count > mem::spare() / 8 {
        return 0;
    }
    // SAFETY: the layer's list of `count` addresses
    let pages = unsafe { core::slice::from_raw_parts(pages, count) };
    paging::map_window(pages).unwrap_or(0)
}

pub(super) extern "sysv64" fn dk_vunmap(address: u64, count: usize) {
    paging::unmap_window(address, count as u64);
}

/// The live blocks: their physical address and order.
static BLOCKS: Lock<BTreeMap<u64, u32>> = Lock::new(BTreeMap::new());

fn layout(order: u32) -> Option<Layout> {
    // aligned to its size, as Linux's blocks are
    Layout::from_size_align((PAGE as usize) << order, (PAGE as usize) << order).ok()
}

pub(super) extern "sysv64" fn dk_vmemmap() -> u64 {
    paging::VMEMMAP
}

/// A zeroed block of `2^order` pages below the physical address `limit` (`GFP_DMA32`) whose `struct page`s (of
/// `struct_size` bytes) are backed, or 0. It is the lowest free one, so also without a limit it lies where a device
/// with 32 bit addresses reaches while such memory is free.
pub(super) extern "sysv64" fn dk_pages(order: u32, struct_size: usize, limit: u64) -> u64 {
    if order > MAX_ORDER || struct_size > 256 {
        return 0;
    }
    let Some(layout) = layout(order).filter(|l| l.size() <= mem::spare()) else { return 0 };
    let memory = mem::alloc_below(layout, limit);
    if memory.is_null() {
        return 0;
    }
    let at = phys::of(memory);
    let first = paging::VMEMMAP + at / PAGE * struct_size as u64;
    if !paging::back_vmemmap(first, first + (struct_size << order) as u64) {
        // SAFETY: just allocated with this layout
        unsafe { dealloc(memory, layout) };
        return 0;
    }
    BLOCKS.lock().insert(at, order);
    at
}

/// The first address of the live block `address` lies in, or 0.
pub(super) extern "sysv64" fn dk_pages_head(address: u64) -> u64 {
    let blocks = BLOCKS.lock();
    match blocks.range(..=address).next_back() {
        Some((&at, &order)) if address < at + (PAGE << order) => at,
        _ => 0,
    }
}

/// Frees the block that starts at `at`; anything else is ignored.
pub(super) extern "sysv64" fn dk_pages_free(at: u64) {
    let Some(order) = BLOCKS.lock().remove(&at) else { return };
    let Some(layout) = layout(order) else { return };
    // SAFETY: a live block of `dk_pages`
    unsafe { dealloc(phys::ptr(at), layout) }
}
