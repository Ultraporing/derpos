//! Page tables, the program's memory and brk (mmap and its relatives: `space.rs`).

use super::{elf32, *};

impl Process {
    pub(super) fn page(&mut self) -> Result<u64, &'static str> {
        if self.pages.len() >= PAGE_LIMIT || crate::mem::spare() < PAGE as usize {
            return Err("program uses too much memory");
        }
        let page = unsafe { alloc_zeroed(page_layout()) } as u64;
        if page == 0 {
            return Err("out of memory");
        }
        self.pages.insert(page);
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        Ok(page)
    }

    /// How many pages the program may still get.
    pub(super) fn page_budget(&self) -> u64 {
        let free = crate::mem::spare() as u64 / PAGE;
        (PAGE_LIMIT.saturating_sub(self.pages.len()) as u64).min(free)
    }

    /// The page table entry for `address`; `None` if there is no table and
    /// `create` is off.
    pub(super) fn entry(&mut self, address: u64, create: bool) -> Result<Option<*mut u64>, &'static str> {
        let mut table = self.root;
        for shift in [39, 30, 21] {
            let entry = unsafe { (table as *mut u64).add((address >> shift & 511) as usize) };
            unsafe {
                if *entry & PRESENT == 0 {
                    if !create {
                        return Ok(None);
                    }
                    *entry = self.page()? | PRESENT | WRITABLE | USER;
                }
                if shift < 39 && *entry & HUGE != 0 {
                    // the kernel's 2 MiB identity pages: only the first GiB of a program that
                    // is not position independent gets its own page tables instead
                    if !create || !self.low || !(LOW_START..mem::low_end()).contains(&address) || shift != 21 {
                        return Ok(None);
                    }
                    *entry = self.page()? | PRESENT | WRITABLE | USER;
                }
                table = *entry & ADDRESS;
            }
        }
        Ok(Some(unsafe { (table as *mut u64).add((address >> 12 & 511) as usize) }))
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
        (BASE..self.window_end()).contains(&address) || (self.low && (LOW_START..mem::low_end()).contains(&address))
    }

    /// Where the program's window ends: a 32 bit program has all of its 4 GiB there.
    fn window_end(&self) -> u64 {
        if self.compat_root != 0 { BASE + elf32::WINDOW32 } else { END }
    }

    /// Private page tables for the first GiB, where programs that are not position independent live.
    pub(super) fn prepare_low(&mut self) -> Result<(), &'static str> {
        if self.low {
            return Ok(());
        }
        if !mem::low_reserved() {
            return Err("the memory for programs that are not position independent is in use by the firmware");
        }
        unsafe {
            let pml4 = self.root as *mut u64;
            let old_pdpt = *pml4 & ADDRESS;
            if *pml4 & PRESENT == 0 || *(old_pdpt as *const u64) & HUGE != 0 {
                return Err("unexpected kernel page tables");
            }
            let pdpt = self.page()?;
            core::ptr::copy_nonoverlapping(old_pdpt as *const u64, pdpt as *mut u64, 512);
            let old_pd = *(pdpt as *const u64) & ADDRESS;
            let pd = self.page()?;
            core::ptr::copy_nonoverlapping(old_pd as *const u64, pd as *mut u64, 512);
            *(pdpt as *mut u64) = pd | PRESENT | WRITABLE | USER;
            *pml4 = pdpt | PRESENT | WRITABLE | USER;
        }
        self.low = true;
        Ok(())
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

    /// The physical address of a byte the program may read (and write).
    pub(super) fn translate(&mut self, address: u64, write: bool) -> Option<u64> {
        if !self.user_address(address) {
            return None;
        }
        let entry = unsafe { *self.entry(address, false).ok()?? };
        let needed = PRESENT | USER | if write { WRITABLE } else { 0 };
        (entry & needed == needed).then_some((entry & ADDRESS) + address % PAGE)
    }

    /// Is every byte of the range accessible to the program?
    pub(super) fn accessible(&mut self, address: u64, length: u64, write: bool) -> bool {
        let Some(end) = address.checked_add(length) else { return false };
        if !(address >= BASE && end <= self.window_end() || self.low && address >= LOW_START && end <= mem::low_end()) {
            return false;
        }
        let mut page = address & !(PAGE - 1);
        while page < end {
            if self.translate(page, write).is_none() {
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
            let offset = address % PAGE;
            let length = data.len().min((PAGE - offset) as usize);
            // a page that has rights keeps them: the frame is written
            let page = address - offset;
            let physical = match self.mapped(page).filter(|e| e & EXACT != 0) {
                Some(entry) => entry & ADDRESS,
                None => self.map(page, write, execute)?,
            };
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (physical + offset) as *mut u8, length) }
            address += length as u64;
            data = &data[length..];
        }
        Ok(())
    }

    /// An aligned word of the loaded image.
    pub(super) fn read_word(&mut self, address: u64) -> Result<u64, &'static str> {
        let physical = self.translate(address, false).filter(|_| address % 8 == 0).ok_or("damaged ELF file")?;
        Ok(unsafe { *(physical as *const u64) })
    }

    /// A page of `child` at `address` with the content of the page `pte` and the same rights.
    fn inherit(child: &mut Process, address: u64, pte: u64) -> Result<(), &'static str> {
        let frame = child.page()?;
        let entry = child.entry(address, true)?.ok_or("no page table")?;
        // SAFETY: an entry of the child's tables, and two different frames
        unsafe {
            *entry = frame | (pte & !(ADDRESS | ALIAS));
            core::ptr::copy_nonoverlapping((pte & ADDRESS) as *const u8, frame as *mut u8, PAGE as usize)
        }
        Ok(())
    }

    /// Copies every page of the user window into `child`.
    pub(super) fn copy_memory(&mut self, child: &mut Process) -> Result<(), &'static str> {
        let pdpt = unsafe { *(self.root as *const u64).add((BASE >> 39 & 511) as usize) };
        if pdpt & PRESENT == 0 {
            return Ok(());
        }
        let level = |table: u64, i: usize| unsafe { *(table as *const u64).add(i) };
        if self.low {
            // the private first GiB: only the 2 MiB slots of the fixed range hold program pages
            child.prepare_low()?;
            let pd = level(level(self.root, 0) & ADDRESS, 0) & ADDRESS;
            for j in (LOW_START >> 21) as usize..(mem::low_end() >> 21) as usize {
                let entry = level(pd, j);
                if entry & PRESENT == 0 || entry & HUGE != 0 {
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

    /// Maps the pages at `from` a second time, read only and not executable, where the kernel chooses (`to` if given:
    /// a range that was let go before). The frames stay the ones of `from`, which owns them.
    pub(super) fn alias_read_only(&mut self, from: u64, pages: u64, to: Option<u64>) -> Option<u64> {
        let start = match to {
            Some(start) => start,
            None => {
                let start = self.next_mapping;
                if pages == 0 || start.checked_add(pages * PAGE)? > self.map_limit {
                    return None;
                }
                self.next_mapping += (pages + 1) * PAGE;
                self.space.guards.insert(start + pages * PAGE);
                start
            }
        };
        for i in 0..pages {
            let entry = self.translate(from + i * PAGE, false).zip(self.entry(start + i * PAGE, true).ok().flatten());
            let Some((physical, entry)) = entry else {
                self.drop_alias(start, i); // what was set is taken away again
                return None;
            };
            // SAFETY: the entry of a page of the program's window
            unsafe { *entry = (physical & ADDRESS) | PRESENT | USER | NO_EXECUTE | ALIAS | EXACT }
        }
        Some(start)
    }

    /// Takes the pages of an alias away again.
    pub(super) fn drop_alias(&mut self, start: u64, pages: u64) {
        self.release(start, pages);
    }

    /// brk: the heap grows in pages and never shrinks.
    pub(super) fn set_brk(&mut self, address: u64) -> i64 {
        if address > self.brk && address <= self.brk_limit {
            let mut page = self.brk.div_ceil(PAGE) * PAGE;
            while page < address {
                if self.map(page, true, false).is_err() {
                    return self.brk as i64;
                }
                page += PAGE;
            }
            self.brk = address;
        }
        self.brk as i64
    }
}
