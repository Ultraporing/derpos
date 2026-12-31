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

/// The live blocks, by their physical address.
static BLOCKS: Lock<BTreeMap<u64, Block>> = Lock::new(BTreeMap::new());
/// Blocks whose pages are freed one by one (`split_page`): their order and how many pages are still held.
static SPLIT: Lock<BTreeMap<u64, (u32, u32)>> = Lock::new(BTreeMap::new());

#[derive(Clone, Copy)]
enum Block {
    /// A block of `2^order` pages.
    Whole(u32),
    /// One page of the split block at this address: the heap gets the block back with its last page.
    Piece(u64),
}

impl Block {
    fn pages(self) -> u64 {
        match self {
            Block::Whole(order) => 1 << order,
            Block::Piece(_) => 1,
        }
    }
}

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
    BLOCKS.lock().insert(at, Block::Whole(order));
    at
}

/// The first address of the live block `address` lies in, or 0.
pub(super) extern "sysv64" fn dk_pages_head(address: u64) -> u64 {
    let blocks = BLOCKS.lock();
    match blocks.range(..=address).next_back() {
        Some((&at, &block)) if address < at + block.pages() * PAGE => at,
        _ => 0,
    }
}

/// Makes each page of the block at `at` a block of its own; -1 if there is none such.
pub(super) extern "sysv64" fn dk_pages_split(at: u64) -> i32 {
    let mut blocks = BLOCKS.lock();
    let Some(&Block::Whole(order)) = blocks.get(&at) else { return -1 };
    if order > 0 {
        SPLIT.lock().insert(at, (order, 1 << order));
        for i in 0..1u64 << order {
            blocks.insert(at + i * PAGE, Block::Piece(at));
        }
    }
    0
}

/// Frees the block that starts at `at`; anything else is ignored.
pub(super) extern "sysv64" fn dk_pages_free(at: u64) {
    let Some(block) = BLOCKS.lock().remove(&at) else { return };
    let (at, order) = match block {
        Block::Whole(order) => (at, order),
        Block::Piece(first) => {
            let mut split = SPLIT.lock();
            let Some(entry) = split.get_mut(&first) else { return };
            entry.1 -= 1;
            if entry.1 > 0 {
                return;
            }
            let order = entry.0;
            split.remove(&first);
            (first, order)
        }
    };
    let Some(layout) = layout(order) else { return };
    // SAFETY: a live block of `dk_pages`, none of whose pages is held
    unsafe { dealloc(phys::ptr(at), layout) }
}
