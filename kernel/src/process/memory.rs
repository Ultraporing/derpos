//! Page tables, the program's memory and brk (mmap and its relatives: `space.rs`).

use super::revoke::REVOCABLE;
use super::{elf32, *};
use crate::limits;

impl Process {
    pub(super) fn page(&mut self) -> Result<u64, &'static str> {
        if self.pages.len() + self.gpu_pages() >= limits::program_pages() || crate::mem::spare() < PAGE as usize {
            return Err("program uses too much memory");
        }
        let page = mem::alloc_frame().ok_or("out of memory")?;
        self.pages.insert(page);
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        Ok(page)
    }

    /// The pages of the GPU buffers it made.
    fn gpu_pages(&self) -> usize {
        (self.own.gpu.load(Ordering::Relaxed) / PAGE) as usize
    }

    /// How many pages the program may still get.
    pub(super) fn page_budget(&self) -> u64 {
        let free = crate::mem::spare() as u64 / PAGE;
        (limits::program_pages().saturating_sub(self.pages.len() + self.gpu_pages()) as u64).min(free)
    }

    /// The page table entry for `address`; `None` if there is no table and
    /// `create` is off.
    pub(super) fn entry(&mut self, address: u64, create: bool) -> Result<Option<*mut u64>, &'static str> {
        let mut table = self.root;
        for shift in [39, 30, 21] {
            let entry = unsafe { phys::ptr::<u64>(table).add((address >> shift & 511) as usize) };
            unsafe {
                if *entry & PRESENT == 0 {
                    if !create {
                        return Ok(None);
                    }
                    *entry = self.page()? | PRESENT | WRITABLE | USER;
                }
                // a program's tables hold none: below a huge page of the kernel's maps lies data, not a table
                if shift < 39 && *entry & HUGE != 0 {
                    return Ok(None);
                }
                table = *entry & ADDRESS;
            }
        }
        Ok(Some(unsafe { phys::ptr::<u64>(table).add((address >> 12 & 511) as usize) }))
    }

    /// Takes the write right away from a mapped page (the loader had to write relocations and imports into it).
    pub(super) fn make_read_only(&mut self, address: u64) {
        if !self.user_address(address) {
            return;
        }
        if let Ok(Some(entry)) = self.entry(address, false) {
            unsafe {
                if *entry & PRESENT != 0 {
                    *entry = *entry & !WRITABLE | EXACT;
                    self.flush_pages(address & !(PAGE - 1), 1);
                }
            }
        }
    }

    /// Makes the mapped pages of `[from, to)` inaccessible (`present` off) or accessible again. The pages stay the
    /// program's: a Windows program's last stack pages are kept this way until a stack overflow needs them.
    pub(super) fn set_present(&mut self, from: u64, to: u64, present: bool) {
        let mut page = from & !(PAGE - 1);
        while page < to && self.user_address(page) {
            if let Ok(Some(entry)) = self.entry(page, false) {
                // SAFETY: the entry of a page table of this process; invlpg only drops a cached copy of it
                unsafe {
                    if *entry & ADDRESS == 0 || *entry & RETIRED != 0 {
                        // never mapped: nothing to give back
                    } else if present {
                        *entry |= PRESENT;
                    } else {
                        *entry &= !PRESENT;
                        self.flush_pages(page, 1);
                    }
                }
            }
            page += PAGE;
        }
    }

    /// Makes the page at `address` usable and returns its physical address.
    /// Permissions of an already mapped page are widened.
    pub(super) fn user_address(&self, address: u64) -> bool {
        (BASE..self.window_end()).contains(&address) || (self.low && (LOW_START..LOW_END).contains(&address))
    }

    /// Where the program's window ends: a 32 bit program has all of its 4 GiB there.
    fn window_end(&self) -> u64 {
        if self.compat_root != 0 { BASE + elf32::WINDOW32 } else { END }
    }

    pub(super) fn map(&mut self, address: u64, writable: bool, executable: bool) -> Result<u64, &'static str> {
        if !self.user_address(address) {
            return Err("address outside the user window");
        }
        let entry = self.entry(address, true)?.ok_or("no page table")?;
        unsafe {
            if *entry & PRESENT == 0 || *entry & RETIRED != 0 {
                *entry = self.page()? | PRESENT | USER | NO_EXECUTE;
            }
            // rights that were set on purpose (mmap, mprotect) are not widened
            if *entry & EXACT != 0 {
                return Ok(*entry & ADDRESS);
            }
            // widening rights needs no invlpg: a CPU that finds a stale entry too narrow walks the tables again
            // before it faults (only taking rights away, `make_read_only`, has to flush)
            if writable {
                *entry |= WRITABLE;
            }
            if executable {
                *entry &= !NO_EXECUTE;
            }
            Ok(*entry & ADDRESS)
        }
    }

    /// The `PAGE_*` value of Windows for a page as the page table has it, None if nothing is mapped there.
    pub(super) fn page_protection(&mut self, address: u64) -> Option<u32> {
        if !self.user_address(address) {
            return None;
        }
        let entry = unsafe { *self.entry(address, false).ok()?? };
        if entry & (PRESENT | NONE) == PRESENT | NONE {
            return Some(0x01);
        }
        if entry & (PRESENT | USER) != PRESENT | USER {
            return None;
        }
        Some(match (entry & WRITABLE != 0, entry & NO_EXECUTE == 0) {
            (true, true) => 0x40,
            (true, false) => 0x04,
            (false, true) => 0x20,
            (false, false) => 0x02,
        })
    }

    /// Where the kernel reads (and writes) a byte the program may read (and write).
    pub(super) fn translate(&mut self, address: u64, write: bool) -> Option<u64> {
        if !self.user_address(address) {
            return None;
        }
        self.grow_stack(address);
        let entry = self.access(address & !(PAGE - 1), write)?;
        // a driver may take a revocable page back at any time, except while this thread is its processor
        if entry & REVOCABLE != 0 && !super::dri::holds_processor() {
            return None;
        }
        Some(phys::phys_to_virt((entry & ADDRESS) + address % PAGE))
    }

    /// Is every byte of the range accessible to the program?
    pub(super) fn accessible(&mut self, address: u64, length: u64, write: bool) -> bool {
        let Some(end) = address.checked_add(length) else { return false };
        if !(address >= BASE && end <= self.window_end() || self.low && address >= LOW_START && end <= LOW_END) {
            return false;
        }
        let mut page = address & !(PAGE - 1);
        while page < end {
            self.grow_stack(page);
            if self.access(page, write).is_none() {
                return false;
            }
            page += PAGE;
        }
        true
    }

    /// Copies into the (not necessarily active) address space, mapping pages.
    pub(super) fn copy_in(
        &mut self,
        mut address: u64,
        mut data: &[u8],
        write: bool,
        execute: bool,
    ) -> Result<(), &'static str> {
        while !data.is_empty() {
            // the addresses may come from the program: the rest of its tables are the kernel's
            if !self.user_address(address) {
                return Err("address outside the user window");
            }
            let offset = address % PAGE;
            let length = data.len().min((PAGE - offset) as usize);
            // a page that has rights keeps them: the frame is written
            let page = address - offset;
            let frame = match self.mapped(page).filter(|e| e & EXACT != 0) {
                Some(entry) => entry & ADDRESS,
                None => self.map(page, write, execute)?,
            };
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), phys::ptr(frame + offset), length) }
            address += length as u64;
            data = &data[length..];
        }
        Ok(())
    }

    /// An aligned word of the loaded image.
    pub(super) fn read_word(&mut self, address: u64) -> Result<u64, &'static str> {
        let seen = self.translate(address, false).filter(|_| address % 8 == 0).ok_or("damaged ELF file")?;
        Ok(unsafe { *(seen as *const u64) })
    }

    /// A page of `child` at `address` with the content of the page `pte` and the same rights.
    fn inherit(child: &mut Process, address: u64, pte: u64) -> Result<(), &'static str> {
        // a driver's memory is shared, as the mapping is (`Process::devices`); the child faults revocable pages in
        if pte & REVOCABLE != 0 {
            if child.space.sink == 0 {
                child.space.sink = child.page()?;
            }
            let sink = child.space.sink;
            let entry = child.entry(address, true)?.ok_or("no page table")?;
            // SAFETY: an entry of the child's tables
            unsafe { *entry = super::revoke::revoked(pte, sink) }
            return Ok(());
        }
        if pte & DEVICE != 0 {
            let entry = child.entry(address, true)?.ok_or("no page table")?;
            // SAFETY: an entry of the child's tables
            unsafe { *entry = pte }
            return Ok(());
        }
        let frame = child.page()?;
        let entry = child.entry(address, true)?.ok_or("no page table")?;
        // SAFETY: an entry of the child's tables, and two different frames
        unsafe {
            *entry = frame | (pte & !(ADDRESS | ALIAS));
            core::ptr::copy_nonoverlapping(phys::ptr::<u8>(pte & ADDRESS), phys::ptr(frame), PAGE as usize)
        }
        Ok(())
    }

    /// Copies every page of the user window into `child`.
    pub(super) fn copy_memory(&mut self, child: &mut Process) -> Result<(), &'static str> {
        let pdpt = unsafe { *phys::ptr::<u64>(self.root).add((BASE >> 39 & 511) as usize) };
        if pdpt & PRESENT == 0 {
            return Ok(());
        }
        let level = |table: u64, i: usize| unsafe { *phys::ptr::<u64>(table).add(i) };
        child.low = self.low;
        // the fixed range lies in the first GiB; its page directory exists once something was mapped there
        let pml4e = level(self.root, 0);
        let pdpte = if self.low && pml4e & PRESENT != 0 { level(pml4e & ADDRESS, 0) } else { 0 };
        if pdpte & PRESENT != 0 {
            for j in (LOW_START >> 21) as usize..(LOW_END >> 21) as usize {
                let entry = level(pdpte & ADDRESS, j);
                if entry & PRESENT == 0 {
                    continue;
                }
                for k in 0..512 {
                    let pte = level(entry & ADDRESS, k);
                    if pte & (PRESENT | RETIRED) == PRESENT {
                        Self::inherit(child, (j as u64) << 21 | (k as u64) << 12, pte)?;
                    }
                }
            }
        }
        for i in 0..512 {
            let pd = level(pdpt & ADDRESS, i);
            for j in (0..512).filter(|_| pd & PRESENT != 0) {
                let pt = level(pd & ADDRESS, j);
                for k in (0..512).filter(|_| pt & PRESENT != 0) {
                    let pte = level(pt & ADDRESS, k);
                    let address = BASE + ((i as u64) << 30 | (j as u64) << 21 | (k as u64) << 12);
                    if pte & (PRESENT | RETIRED) == PRESENT && (BASE..self.window_end()).contains(&address) {
                        Self::inherit(child, address, pte)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Maps the pages at `from` a second time, read only and not executable, where the kernel chooses. The frames
    /// stay the ones of `from`, which owns them.
    pub(super) fn alias_read_only(&mut self, from: u64, pages: u64) -> Option<u64> {
        if pages == 0 {
            return None;
        }
        let start = self.place(pages, 1)?;
        for i in 0..pages {
            let entry = self.translate(from + i * PAGE, false).zip(self.entry(start + i * PAGE, true).ok().flatten());
            let Some((seen, entry)) = entry else {
                self.drop_alias(start, i); // what was set is taken away again
                return None;
            };
            // SAFETY: the entry of a page of the program's window
            unsafe { *entry = (phys::virt_to_phys(seen) & ADDRESS) | PRESENT | USER | NO_EXECUTE | ALIAS | EXACT }
        }
        Some(start)
    }

    /// Maps `frames`, which somebody else owns, in one piece where the kernel chooses.
    pub(super) fn map_shared(&mut self, frames: &[u64], write: bool) -> Option<u64> {
        let start = self.place(frames.len() as u64, 1)?;
        let write = if write { WRITABLE } else { 0 };
        for (i, &frame) in frames.iter().enumerate() {
            let Some(entry) = self.entry(start + i as u64 * PAGE, true).ok().flatten() else {
                self.drop_alias(start, i as u64);
                return None;
            };
            // SAFETY: the entry of a page of the program's window that maps nothing
            unsafe { *entry = frame | PRESENT | USER | NO_EXECUTE | ALIAS | EXACT | write }
        }
        Some(start)
    }

    /// Takes the pages of an alias away again.
    pub(super) fn drop_alias(&mut self, start: u64, pages: u64) {
        self.unmap(start, pages);
    }

    /// brk: the heap grows in pages and never shrinks.
    pub(super) fn set_brk(&mut self, address: u64) -> i64 {
        if address > self.brk && address <= self.brk_limit {
            // the runs of pages that this call mapped: (start, pages, what their entries were)
            let mut added: Vec<(u64, u64, u64)> = Vec::new();
            let mut page = self.brk.div_ceil(PAGE) * PAGE;
            while page < address {
                // SAFETY: the entry of a page table of this process
                let before = self.entry(page, false).ok().flatten().map_or(0, |e| unsafe { *e });
                let new = before & PRESENT == 0 || before & RETIRED != 0;
                if new {
                    if let Some(run) = added.last_mut().filter(|r| r.0 + r.1 * PAGE == page && r.2 == before) {
                        run.1 += 1;
                    } else if added.try_reserve(1).is_ok() {
                        added.push((page, 1, before));
                    } else {
                        break;
                    }
                }
                if self.map(page, true, false).is_err() {
                    break;
                }
                page += PAGE;
            }
            if page < address {
                // all or nothing
                self.unmap_added(&added);
                return self.brk as i64;
            }
            self.brk = address;
        }
        self.brk as i64
    }

    /// Gives back the pages of a `brk` that failed half way. What was mapped before stays.
    fn unmap_added(&mut self, added: &[(u64, u64, u64)]) {
        for &(start, pages, before) in added {
            for i in 0..pages {
                let Ok(Some(entry)) = self.entry(start + i * PAGE, false) else { continue };
                // SAFETY: the entry of a page of this process that only this call mapped
                unsafe {
                    // the run's last page may have found no frame: its entry is as before
                    if *entry == before {
                        continue;
                    }
                    let frame = *entry & ADDRESS;
                    *entry = before;
                    if self.flush_pages(start + i * PAGE, 1) && self.pages.remove(&frame) {
                        mem::free_frame(frame);
                    }
                }
            }
        }
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
    }
}
