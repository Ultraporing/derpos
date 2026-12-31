//! The segments a program gets while it runs: the LDT, the global memory API (one selector per block, at most 64 KiB)
//! and the local heap inside the automatic data segment. The heaps' bookkeeping is the kernel's own, so the program
//! cannot damage it.

use super::api::{Call, Far, Function, function};
use super::*;
use crate::cpu::ldt::ENTRIES;
use core::sync::atomic::AtomicU64;

pub(super) const API: &[Function] = &[
    function("KERNEL", 4, "LOCALINIT", 6, one),
    function("KERNEL", 5, "LOCALALLOC", 4, local_alloc),
    function("KERNEL", 6, "LOCALREALLOC", 6, local_realloc),
    function("KERNEL", 7, "LOCALFREE", 2, local_free),
    function("KERNEL", 8, "LOCALLOCK", 2, local_lock),
    function("KERNEL", 9, "LOCALUNLOCK", 2, zero),
    function("KERNEL", 10, "LOCALSIZE", 2, local_size),
    function("KERNEL", 15, "GLOBALALLOC", 6, global_alloc),
    function("KERNEL", 16, "GLOBALREALLOC", 8, global_realloc),
    function("KERNEL", 17, "GLOBALFREE", 2, global_free),
    function("KERNEL", 18, "GLOBALLOCK", 2, global_lock),
    function("KERNEL", 19, "GLOBALUNLOCK", 2, zero),
    function("KERNEL", 20, "GLOBALSIZE", 2, global_size),
    function("KERNEL", 21, "GLOBALHANDLE", 2, global_handle),
    function("KERNEL", 23, "LOCKSEGMENT", 2, zero),
    function("KERNEL", 24, "UNLOCKSEGMENT", 2, zero),
];

/// Blocks a local heap may be cut into.
const LOCAL_BLOCKS: usize = 4096;

/// Where segment `n` lies in the program's memory: `SEGMENTS + n * 64 KiB`.
pub(super) fn segment_base(index: usize) -> u64 {
    SEGMENTS + index as u64 * 0x1_0000
}

/// A segment descriptor of ring 3, byte granular: 16 bit code, or data whose B bit is set (see the module above).
pub(super) fn descriptor(base: u64, length: usize, code: bool) -> u64 {
    let limit = length.clamp(1, 0x1_0000) as u64 - 1;
    // present, ring 3, accessed (the CPU never writes the table); readable code or writable data
    let (access, flags) = if code { (0xFB, 0) } else { (0xF3, 4) };
    limit & 0xFFFF | (base & 0xFF_FFFF) << 16 | access << 40 | (limit >> 16) << 48 | flags << 52 | (base >> 24) << 56
}

fn length_of(descriptor: u64) -> usize {
    ((descriptor & 0xFFFF | (descriptor >> 48 & 0xF) << 16) + 1) as usize
}

/// The local heap: blocks in order, without gaps between them.
#[derive(Default)]
pub(super) struct Local {
    blocks: Vec<(u32, u32, bool)>, // offset, size, used
}

impl Local {
    pub fn new((start, end): (u32, u32)) -> Local {
        // offset 0 stands for failure
        let start = start.max(2);
        if end <= start {
            return Local::default();
        }
        Local { blocks: alloc::vec![(start, end - start, false)] }
    }

    fn alloc(&mut self, size: u32) -> Option<u32> {
        let size = size.max(2).checked_add(1)? & !1;
        let i = self.blocks.iter().position(|b| !b.2 && b.1 >= size)?;
        let (at, have, _) = self.blocks[i];
        if have > size && self.blocks.len() < LOCAL_BLOCKS {
            self.blocks.insert(i + 1, (at + size, have - size, false));
            self.blocks[i].1 = size;
        }
        self.blocks[i].2 = true;
        Some(at)
    }

    fn find(&self, at: u32) -> Option<usize> {
        self.blocks.iter().position(|b| b.0 == at && b.2)
    }

    fn free(&mut self, at: u32) -> bool {
        let Some(mut i) = self.find(at) else { return false };
        self.blocks[i].2 = false;
        if self.blocks.get(i + 1).is_some_and(|b| !b.2) {
            self.blocks[i].1 += self.blocks.remove(i + 1).1;
        }
        if i > 0 && !self.blocks[i - 1].2 {
            i -= 1;
            self.blocks[i].1 += self.blocks.remove(i + 1).1;
        }
        true
    }

    fn size(&self, at: u32) -> u32 {
        self.find(at).map_or(0, |i| self.blocks[i].1)
    }
}

impl Process {
    /// A new segment of `length` zeroed bytes: its LDT index. None if there is none left.
    pub(super) fn add_segment(&mut self, length: usize, code: bool) -> Option<usize> {
        let ldt = self.win16.as_ref()?.ldt.clone();
        let index = (1..ENTRIES).find(|&i| ldt[i].load(Ordering::Relaxed) == 0)?;
        self.set_segment(index, 0, length, code)?;
        Some(index)
    }

    /// Makes segment `index` `length` bytes long; the bytes from `keep` on are zeroed.
    fn set_segment(&mut self, index: usize, keep: usize, length: usize, code: bool) -> Option<()> {
        let (base, length) = (segment_base(index), length.clamp(1, 0x1_0000));
        if length > keep {
            if crate::mem::spare() / 4 < length {
                return None;
            }
            let zeros = alloc::vec![0u8; length - keep];
            self.copy_in(BASE + base + keep as u64, &zeros, !code, code).ok()?;
        }
        self.win16.as_ref()?.ldt[index].store(descriptor(base, length, code), Ordering::Relaxed);
        Some(())
    }

    /// The LDT index of a global block the program has allocated, by its handle or selector.
    fn global(&self, handle: u16) -> Option<usize> {
        let index = (handle >> 3) as usize;
        (handle & 4 != 0 && self.win16.as_ref()?.globals.contains(&index)).then_some(index)
    }

    fn global_length(&self, index: usize) -> usize {
        self.win16.as_ref().map_or(0, |w| length_of(w.ldt[index].load(Ordering::Relaxed)))
    }
}

fn zero(_: &mut Call) -> Option<u32> {
    Some(0)
}

fn one(_: &mut Call) -> Option<u32> {
    Some(1)
}

/// GlobalAlloc(flags, size): a fixed block's handle is its selector, a movable one's the selector less one.
fn global_alloc(call: &mut Call) -> Option<u32> {
    let (size, flags) = (call.long(0)?, call.word(4)?);
    if size > 0x1_0000 {
        return Some(0);
    }
    let Some(index) = call.process.add_segment(size as usize, false) else { return Some(0) };
    call.process.win16.as_mut()?.globals.insert(index);
    let selector = image::selector(index) as u32;
    Some(if flags & 2 != 0 { selector & !1 } else { selector })
}

fn global_realloc(call: &mut Call) -> Option<u32> {
    let (flags, size, handle) = (call.word(0)?, call.long(2)?, call.word(6)?);
    let Some(index) = call.process.global(handle) else { return Some(0) };
    // GMEM_MODIFY changes flags only
    if flags & 0x80 != 0 {
        return Some(handle as u32);
    }
    if size > 0x1_0000 {
        return Some(0);
    }
    let old = call.process.global_length(index);
    Some(call.process.set_segment(index, old, size as usize, false).map_or(0, |()| handle as u32))
}

pub(super) fn global_free(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let Some(index) = call.process.global(handle) else { return Some(handle as u32) };
    // the block the program's stack is in stays: returning to a selector without a segment would fault in the kernel
    if (call.ss >> 3) as usize == index {
        return Some(handle as u32);
    }
    let win16 = call.process.win16.as_mut()?;
    win16.globals.remove(&index);
    win16.ldt[index].store(0, Ordering::Relaxed);
    // a resource in this block is loaded anew the next time
    win16.resources.iter_mut().filter(|r| r.block == index).for_each(|r| r.block = 0);
    Some(0)
}

pub(super) fn global_lock(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let index = call.process.global(handle);
    Some(index.map_or(0, |i| (image::selector(i) as u32) << 16))
}

fn global_size(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    Some(call.process.global(handle).map_or(0, |i| call.process.global_length(i) as u32))
}

fn global_handle(call: &mut Call) -> Option<u32> {
    let selector = call.word(0)?;
    let index = call.process.global(selector);
    Some(index.map_or(0, |i| {
        let selector = image::selector(i) as u32;
        selector << 16 | selector & !1
    }))
}

/// LocalAlloc(flags, size): the handle is the offset itself.
fn local_alloc(call: &mut Call) -> Option<u32> {
    let (size, flags) = (call.word(0)? as u32, call.word(2)?);
    let win16 = call.process.win16.as_mut()?;
    let data = win16.data;
    let Some(at) = win16.local.alloc(size) else { return Some(0) };
    if flags & 0x40 != 0 {
        let zeros = alloc::vec![0u8; win16.local.size(at) as usize];
        call.write(Far { segment: data, offset: at as u16 }, &zeros)?;
    }
    Some(at)
}

fn local_realloc(call: &mut Call) -> Option<u32> {
    let (flags, size, at) = (call.word(0)?, call.word(2)? as u32, call.word(4)? as u32);
    let win16 = call.process.win16.as_mut()?;
    let (data, old) = (win16.data, win16.local.size(at));
    if old == 0 {
        return Some(0);
    }
    if flags & 0x80 != 0 || size <= old {
        return Some(at);
    }
    let Some(new) = win16.local.alloc(size) else { return Some(0) };
    let from = call.process.segment_address(data, at, old as usize, false)?;
    let to = call.process.segment_address(data, new, old as usize, true)?;
    // SAFETY: two blocks of the heap inside the program's data segment, both checked; they do not overlap
    usercopy::copy(from, to, old as usize);
    call.process.win16.as_mut()?.local.free(at);
    Some(new)
}

fn local_free(call: &mut Call) -> Option<u32> {
    let at = call.word(0)?;
    let freed = call.process.win16.as_mut()?.local.free(at as u32);
    Some(if freed { 0 } else { at as u32 })
}

fn local_lock(call: &mut Call) -> Option<u32> {
    let at = call.word(0)? as u32;
    Some(if call.process.win16.as_ref()?.local.size(at) == 0 { 0 } else { at })
}

fn local_size(call: &mut Call) -> Option<u32> {
    let at = call.word(0)? as u32;
    Some(call.process.win16.as_ref()?.local.size(at))
}

/// Checks of the local heap, for `selftest`.
pub(super) fn selftest() -> bool {
    let mut heap = Local::new((0, 100));
    let (a, b) = (heap.alloc(10), heap.alloc(11));
    let split = a == Some(2) && b == Some(12) && heap.size(12) == 12 && heap.alloc(200).is_none();
    let merged = heap.free(2) && heap.free(12) && !heap.free(12) && heap.alloc(98) == Some(2);
    split && merged && heap.alloc(1).is_none()
}

pub(super) type Ldt = Arc<[AtomicU64]>;

/// An empty table.
pub(super) fn empty_ldt() -> Ldt {
    (0..ENTRIES).map(|_| AtomicU64::new(0)).collect()
}
