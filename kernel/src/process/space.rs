//! What a program's memory is taken from and given back to: mmap, munmap, mprotect and mremap, which `VirtualAlloc`,
//! `VirtualFree` and `VirtualProtect` use too.
//!
//! Other threads of the program may hold pointers that were checked before (asleep in read, in a futex...), so
//! taking a page away must never make the kernel fault: a released page shows the program's sink page, a page
//! without rights keeps its frame, both for supervisor mode only; a late write of the kernel to a page that became
//! read only is let through (`write_to_restricted`). Frames are used again only after every CPU dropped its cached
//! translations.

use super::*;
use alloc::collections::{BTreeMap, BTreeSet};

/// The mappings' free ranges that are remembered; beyond that the smallest is forgotten (only addresses are lost).
const KEPT_HOLES: usize = 4096;
/// The longest range one call may name.
const RANGE_LIMIT: u64 = END - BASE;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
const ENODEV: i64 = -19;

/// Which parts of the area that mmap chooses addresses in are free again.
#[derive(Default)]
pub(super) struct Space {
    holes: BTreeMap<u64, u64>,        // start to end, not touching each other
    low: Option<u64>,                 // the lowest address that was chosen: below it nothing is handed out again
    sink: u64,                        // the frame that released pages show the kernel
    pub(super) guards: BTreeSet<u64>, // the unused pages behind placements: no reservation owns them
}

impl Space {
    /// What a fork takes over: the sink is a page of the parent.
    pub(super) fn inherited(&self) -> Space {
        Space { holes: self.holes.clone(), low: self.low, sink: 0, guards: self.guards.clone() }
    }

    fn add_hole(&mut self, mut start: u64, mut end: u64) {
        if let Some((&before, &its_end)) = self.holes.range(..=start).next_back() {
            if its_end >= start {
                (start, end) = (before, end.max(its_end));
            }
        }
        while let Some((&next, &its_end)) = self.holes.range(start..=end).next() {
            self.holes.remove(&next);
            end = end.max(its_end);
        }
        self.holes.insert(start, end);
        self.trim();
    }

    /// Forgets the smallest holes beyond the number that is kept.
    fn trim(&mut self) {
        while self.holes.len() > KEPT_HOLES {
            let Some(smallest) = self.holes.iter().min_by_key(|&(&s, &e)| e - s).map(|(&s, _)| s) else { return };
            self.holes.remove(&smallest);
        }
    }

    /// `[start, end)` was taken at an address of the program's choice: it is no longer free.
    pub(super) fn carve(&mut self, start: u64, end: u64) {
        let over: Vec<(u64, u64)> =
            self.holes.range(..end).filter(|&(_, &e)| e > start).map(|(&s, &e)| (s, e)).collect();
        for (from, to) in over {
            self.holes.remove(&from);
            if from < start {
                self.holes.insert(from, start);
            }
            if to > end {
                self.holes.insert(end, to);
            }
        }
        self.guards.retain(|&guard| guard < start || guard >= end);
        self.trim();
    }

    /// Takes `length` bytes at a multiple of `align` out of the first hole that has them.
    fn take_hole(&mut self, length: u64, align: u64) -> Option<u64> {
        let (start, end, at) = self.holes.iter().find_map(|(&start, &end)| {
            let at = start.next_multiple_of(align);
            (at.checked_add(length)? <= end).then_some((start, end, at))
        })?;
        self.holes.remove(&start);
        if at > start {
            self.holes.insert(start, at);
        }
        if at + length < end {
            self.holes.insert(at + length, end);
        }
        Some(at)
    }
}

/// The page table entry of a page with the rights `protection` (PROT_READ, PROT_WRITE, PROT_EXEC).
pub(super) fn leaf(frame: u64, protection: u64) -> u64 {
    // no rights: present for the kernel only
    if protection & 7 == 0 {
        return frame | PRESENT | WRITABLE | NO_EXECUTE | NONE | EXACT;
    }
    let write = if protection & 2 != 0 { WRITABLE } else { 0 };
    let execute = if protection & 4 != 0 { 0 } else { NO_EXECUTE };
    frame | PRESENT | USER | EXACT | write | execute
}

/// The page table entry the running tables have for a page of a program; None if the address is no program's or
/// nothing is mapped there.
fn running_entry(address: u64) -> Option<u64> {
    if !user_range(address, 1) {
        return None;
    }
    let mut table: u64;
    // SAFETY: reading CR3
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) table) }
    for shift in [39, 30, 21, 12] {
        // SAFETY: the running tables, seen through the physical map
        let entry = unsafe { *phys::ptr::<u64>(table & ADDRESS).add((address >> shift & 511) as usize) };
        if entry & PRESENT == 0 || (shift > 12 && entry & HUGE != 0) {
            return None;
        }
        table = entry;
    }
    Some(table)
}

/// Is `address` in a page of the running program (one with the user bit)?
pub fn user_page(address: u64) -> bool {
    running_entry(address).is_some_and(|entry| entry & USER != 0)
}

/// Did the kernel fault because it wrote to a page of the running program that was restricted on purpose?
pub fn write_to_restricted(address: u64) -> bool {
    running_entry(address).is_some_and(|entry| entry & (USER | EXACT | WRITABLE) == USER | EXACT)
}

impl Process {
    fn leaf_of(&mut self, page: u64) -> Option<*mut u64> {
        self.entry(page, false).ok().flatten()
    }

    /// The entry of a page that the program has (with or without rights).
    pub(super) fn mapped(&mut self, page: u64) -> Option<u64> {
        if !self.user_address(page) {
            return None;
        }
        // SAFETY: an entry of this process's tables
        let entry = unsafe { *self.leaf_of(page)? };
        (entry & ADDRESS != 0 && entry & RETIRED == 0).then_some(entry)
    }

    pub(super) fn vacant(&mut self, start: u64, pages: u64) -> bool {
        (0..pages).all(|i| self.user_address(start + i * PAGE) && self.mapped(start + i * PAGE).is_none())
    }

    /// The pages of `[address, address + length)`, if that is a range of the user window.
    pub(super) fn page_range(&self, address: u64, length: u64) -> Option<u64> {
        if address % PAGE != 0 || length > RANGE_LIMIT {
            return None;
        }
        let end = address.checked_add(length.div_ceil(PAGE) * PAGE)?;
        let inside = end - address <= RANGE_LIMIT && self.user_address(address);
        (inside && (end == address || self.user_address(end - 1))).then_some((end - address) / PAGE)
    }

    /// Makes the CPUs forget what they know of the pages; false if one of them may still use it.
    pub(super) fn flush_pages(&mut self, start: u64, pages: u64) -> bool {
        if self.own.live.load(Ordering::Acquire) > 1 {
            cpu::tlb::shootdown()
        } else {
            // the one thread runs here; a CPU that ran it before loaded other tables since
            cpu::tlb::flush_local(start, pages);
            true
        }
    }

    /// An address range for `pages` pages at a multiple of `align` pages, with nothing mapped in it.
    pub(super) fn place(&mut self, pages: u64, align: u64) -> Option<u64> {
        let (length, align) = (pages * PAGE, align * PAGE);
        while let Some(start) = self.space.take_hole(length, align) {
            if self.vacant(start, pages) {
                return Some(start);
            }
        }
        loop {
            let start = self.next_mapping.next_multiple_of(align);
            if start.checked_add(length)? > self.map_limit {
                return None; // the stack is above
            }
            // something may sit there that was put at an address of the program's choice
            let taken = (0..pages).map(|i| start + i * PAGE).find(|&page| !self.vacant(page, 1));
            let lowest = Some(self.space.low.map_or(start, |low| low.min(start)));
            let Some(taken) = taken else {
                (self.next_mapping, self.space.low) = (start + length + PAGE, lowest);
                self.space.guards.insert(start + length);
                return Some(start);
            };
            // the room before it stays usable
            if taken > start {
                self.space.add_hole(start, taken);
                self.space.low = lowest;
            }
            self.next_mapping = taken + PAGE;
        }
    }

    /// Remembers that the range may be used again, if it is one that `place` chooses from.
    fn reuse_range(&mut self, start: u64, pages: u64) {
        let Some(low) = self.space.low else { return };
        let (start, end) = (start.max(low), (start + pages * PAGE).min(self.next_mapping));
        if start < end {
            // with the unused page behind it, so that neighbours join; a page that is only decommitted is not one
            let guard = self.space.guards.remove(&end);
            let after = if guard && self.mapped(end).is_none() { PAGE } else { 0 };
            self.space.add_hole(start, end + after);
        }
    }

    /// Puts new zero pages at `start`, where nothing is mapped. On failure nothing is left of it.
    pub(super) fn fill(&mut self, start: u64, pages: u64, protection: u64) -> bool {
        for i in 0..pages {
            let page = start + i * PAGE;
            let done = self.user_address(page)
                && self.entry(page, true).ok().flatten().zip(self.page().ok()).is_some_and(|(entry, frame)| {
                    // SAFETY: an entry of this process's tables that maps nothing
                    unsafe { *entry = leaf(frame, protection) }
                    true
                });
            if !done {
                self.release(start, i);
                return false;
            }
        }
        true
    }

    /// New zeroed memory of `pages` pages at a multiple of `align` pages.
    pub(super) fn allocate(&mut self, pages: u64, align: u64, protection: u64) -> Option<u64> {
        // what cannot fit is refused before anything is mapped
        if pages == 0 || pages > crate::limits::program_pages() as u64 || pages + pages / 512 + 4 > self.page_budget() {
            return None;
        }
        let start = self.place(pages, align)?;
        if !self.fill(start, pages, protection) {
            self.reuse_range(start, pages);
            return None;
        }
        Some(start)
    }

    /// Takes the pages away, keeping the address range. Frames of aliases belong to their source and stay.
    pub(super) fn release(&mut self, start: u64, pages: u64) -> bool {
        if pages == 0 {
            return true;
        }
        if self.space.sink == 0 {
            let Ok(sink) = self.page() else { return false };
            self.space.sink = sink;
        }
        let retired = self.space.sink | PRESENT | WRITABLE | NO_EXECUTE | RETIRED;
        let mut frames = Vec::new();
        for i in 0..pages {
            let Some(entry) = self.mapped(start + i * PAGE) else { continue };
            if let Some(slot) = self.leaf_of(start + i * PAGE) {
                // SAFETY: the entry just read
                unsafe { *slot = retired }
                if entry & ALIAS == 0 {
                    frames.push(entry & ADDRESS);
                }
            }
        }
        if !self.flush_pages(start, pages) {
            return true; // gone for the program; the frames stay its own until it ends
        }
        if !self.devices.is_empty() {
            self.sweep_devices(start, pages);
        }
        for frame in frames {
            if self.pages.remove(&frame) {
                // SAFETY: allocated by `page`, no longer mapped, and no CPU has a translation to it
                unsafe { mem::free_frame(frame) }
            }
        }
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        true
    }

    /// `release`, and the addresses may be handed out again.
    pub(super) fn unmap(&mut self, start: u64, pages: u64) -> bool {
        let done = self.release(start, pages);
        if done {
            self.reuse_range(start, pages);
        }
        done
    }

    pub(super) fn munmap(&mut self, address: u64, length: u64) -> i64 {
        match self.page_range(address, length) {
            Some(pages) if pages > 0 => {
                if self.unmap(address, pages) {
                    0
                } else {
                    ENOMEM
                }
            }
            _ => EINVAL,
        }
    }

    /// The rights of a mapped page become exactly `protection`, and its protection key `key` if there is one: in one
    /// write, so that no thread sees the new rights with the old key.
    fn set_rights(&mut self, page: u64, protection: u64, key: Option<u64>) {
        let Some(entry) = self.mapped(page) else { return };
        // a read only view of another block stays read only
        // so does driver memory of a file that was not writable
        let protection = if entry & (ALIAS | DEVICE_RO) != 0 { protection & !2 } else { protection };
        let key = key.map_or(entry & KEY, |key| key << 59);
        let mut new = leaf(entry & ADDRESS, protection) | (entry & (ALIAS | DEVICE | DEVICE_RO)) | key;
        if entry & PRESENT == 0 {
            new &= !PRESENT; // a guard page of a stack stays one
        }
        if let Some(slot) = self.leaf_of(page) {
            // SAFETY: the entry just read
            unsafe { *slot = new }
        }
    }

    /// mprotect: the pages get exactly these rights. All of them have to be mapped.
    pub(super) fn protect(&mut self, address: u64, length: u64, protection: u64) -> i64 {
        self.protect_keyed(address, length, protection, None)
    }

    /// `protect` that also gives the pages a protection key.
    pub(super) fn protect_keyed(&mut self, address: u64, length: u64, protection: u64, key: Option<u64>) -> i64 {
        if address % PAGE != 0 {
            return EINVAL;
        }
        let Some(pages) = self.page_range(address, length) else { return ENOMEM };
        if protection & 2 != 0 && self.any_read_only_device_page(address, pages) {
            return -13; // EACCES, as Linux without VM_MAYWRITE
        }
        if (0..pages).any(|i| self.mapped(address + i * PAGE).is_none()) {
            return ENOMEM;
        }
        (0..pages).for_each(|i| self.set_rights(address + i * PAGE, protection, key));
        if self.flush_pages(address, pages) { 0 } else { ENOMEM }
    }

    /// `VirtualAlloc(MEM_COMMIT)` inside a reservation: decommitted pages come back as zeros, the others get the
    /// rights.
    pub(super) fn commit(&mut self, start: u64, pages: u64, protection: u64) -> bool {
        for i in 0..pages {
            let page = start + i * PAGE;
            if self.mapped(page).is_some() {
                self.set_rights(page, protection, None);
            } else if !self.fill(page, 1, protection) {
                return false;
            }
        }
        self.flush_pages(start, pages)
    }

    /// The bytes go into the pages whatever their rights are (the frames are written).
    pub(super) fn poke(&mut self, start: u64, data: &[u8]) {
        for (i, chunk) in data.chunks(PAGE as usize).enumerate() {
            if let Some(entry) = self.mapped(start + i as u64 * PAGE) {
                // SAFETY: a frame of this process, and a chunk is at most a page
                unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), phys::ptr(entry & ADDRESS), chunk.len()) }
            }
        }
    }

    /// mmap: private memory, anonymous or a copy of part of an open file (nothing is shared or written back).
    /// `MAP_FIXED` replaces what is at `address`, `MAP_FIXED_NOREPLACE` refuses if something is
    /// there, else `address` is a hint and the kernel chooses if it cannot be followed.
    pub(super) fn mmap(
        &mut self,
        address: u64,
        length: u64,
        protection: u64,
        flags: u64,
        descriptor: u64,
        offset: u64,
    ) -> i64 {
        let pages = length.div_ceil(PAGE);
        let (anonymous, fixed) = (flags & MAP_ANONYMOUS != 0, flags & MAP_FIXED != 0);
        if pages == 0 || pages > crate::limits::program_pages() as u64 || offset % PAGE != 0 {
            return EINVAL;
        }
        if fixed && self.page_range(address, length).is_none() {
            return EINVAL;
        }
        if !anonymous
            && !fixed
            && let Some(perf) = self.perf_of(descriptor)
        {
            return self.perf_mmap(perf, length, protection, offset);
        }
        if !anonymous && let Some(file) = self.memfd_of(descriptor) {
            if flags & 1 != 0 {
                return self.mmap_memory(&file, address, pages, protection, flags, offset);
            }
        }
        if !anonymous && let Some(file) = self.dri_of(descriptor) {
            return self.dri_mmap(&file, address, pages, protection, flags, offset);
        }
        let source = if anonymous {
            None
        } else {
            // writes to a shared mapping would be lost without a word
            if flags & 3 == 1 && protection & 2 != 0 {
                return ENODEV;
            }
            match self.mapped_source(descriptor) {
                Ok(source) => Some(source),
                Err(error) => return error,
            }
        };
        let start = if flags & MAP_FIXED_NOREPLACE != 0 {
            match self.map_exactly(address, pages, protection) {
                Ok(start) => start,
                Err(error) => return error,
            }
        } else if fixed {
            if !self.release(address, pages) || !self.fill(address, pages, protection) {
                return ENOMEM;
            }
            self.space.carve(address, address + pages * PAGE);
            address
        } else {
            let hinted = (address != 0).then(|| self.allocate_at(address, pages, protection)).flatten();
            match hinted.or_else(|| self.allocate(pages, 1, protection)) {
                Some(start) => start,
                None => return ENOMEM,
            }
        };
        if let Some(source) = source
            && let Err(error) = self.copy_file_in(start, source, offset, length)
        {
            self.unmap(start, pages);
            return error;
        }
        start as i64
    }

    /// mmap of a memfd with MAP_SHARED: the file's own frames, seen by every mapping of it.
    fn mmap_memory(
        &mut self,
        file: &Arc<memfd::MemFd>,
        address: u64,
        pages: u64,
        protection: u64,
        flags: u64,
        offset: u64,
    ) -> i64 {
        if !self.may_map_device(address, flags, pages) {
            return ENOMEM;
        }
        // a mapping of a file that is not sealed against writing may become writable (mprotect)
        let mapped = file.map(offset / PAGE, pages, true).or_else(|error| match protection & 2 {
            0 => file.map(offset / PAGE, pages, false),
            _ => Err(error),
        });
        match mapped {
            Ok(mapping) => {
                let writes = mapping.may_write();
                self.map_device(address, flags, protection, writes, devmap::Backing::Memory(mapping))
            }
            Err(error) => error,
        }
    }

    /// mremap: shrinking gives the tail back; growing moves the pages to a new range (`MREMAP_MAYMOVE`).
    pub(super) fn mremap(&mut self, old: u64, old_length: u64, new_length: u64, flags: u64) -> i64 {
        if old % PAGE != 0 || old_length == 0 || new_length == 0 || flags & !1 != 0 {
            return EINVAL;
        }
        let Some(have) = self.page_range(old, old_length) else { return EFAULT };
        if (0..have).any(|i| self.mapped(old + i * PAGE).is_none()) {
            return EFAULT;
        }
        let want = new_length.div_ceil(PAGE);
        if want <= have {
            let kept = old + want * PAGE;
            return if self.unmap(kept, have - want) { old as i64 } else { ENOMEM };
        }
        let grow = want - have;
        // a driver's mapping does not grow (VM_DONTEXPAND)
        if self.any_device_page(old, have) {
            return EFAULT;
        }
        if flags & 1 == 0 || want > crate::limits::program_pages() as u64 || grow + want / 512 + 4 > self.page_budget()
        {
            return ENOMEM;
        }
        match self.relocate(old, have, want) {
            Some(start) => start as i64,
            None => ENOMEM,
        }
    }

    /// Moves `have` pages at `old` to a new range of `want` pages; the added ones get the rights of the last.
    fn relocate(&mut self, old: u64, have: u64, want: u64) -> Option<u64> {
        if self.space.sink == 0 {
            self.space.sink = self.page().ok()?;
        }
        let last = self.mapped(old + (have - 1) * PAGE)?;
        let protection = if last & NONE != 0 {
            0
        } else {
            1 | if last & WRITABLE != 0 { 2 } else { 0 } | if last & NO_EXECUTE == 0 { 4 } else { 0 }
        };
        let start = self.place(want, 1)?;
        // everything that can fail comes before the first page moves
        let tables = (0..have).all(|i| self.entry(start + i * PAGE, true).is_ok_and(|e| e.is_some()));
        if !tables || !self.fill(start + have * PAGE, want - have, protection) {
            self.reuse_range(start, want);
            return None;
        }
        let retired = self.space.sink | PRESENT | WRITABLE | NO_EXECUTE | RETIRED;
        for i in 0..have {
            let (from, to) = (self.leaf_of(old + i * PAGE)?, self.leaf_of(start + i * PAGE)?);
            // SAFETY: entries of this process's tables; the destination maps nothing
            unsafe { (*to, *from) = (*from, retired) }
        }
        self.flush_pages(old, have);
        self.reuse_range(old, have);
        Some(start)
    }
}
