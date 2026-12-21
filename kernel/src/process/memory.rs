//! Page tables, the program's memory, mmap, mprotect and brk.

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
        self.pages.push(page);
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        Ok(page)
    }

    /// How many pages the program may still get.
    fn page_budget(&self) -> u64 {
        let free = crate::mem::spare() as u64 / PAGE;
        (PAGE_LIMIT.saturating_sub(self.pages.len()) as u64).min(free)
    }

    /// The page table entry for `address`; `None` if there is no table and
    /// `create` is off.
    fn entry(&mut self, address: u64, create: bool) -> Result<Option<*mut u64>, &'static str> {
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
                    *entry &= !WRITABLE;
                    core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags));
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
                    if *entry & ADDRESS == 0 {
                        // never mapped: nothing to give back
                    } else if present {
                        *entry |= PRESENT;
                    } else {
                        *entry &= !PRESENT;
                        core::arch::asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags));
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
            if *entry & PRESENT == 0 {
                *entry = self.page()? | PRESENT | USER | NO_EXECUTE;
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
            let physical = self.map(address - offset, write, execute)?;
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
                    if pte & PRESENT != 0 {
                        let address = (j as u64) << 21 | (k as u64) << 12;
                        let to = child.map(address, pte & WRITABLE != 0, pte & NO_EXECUTE == 0)?;
                        unsafe {
                            core::ptr::copy_nonoverlapping((pte & ADDRESS) as *const u8, to as *mut u8, PAGE as usize)
                        }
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
                    if pte & PRESENT != 0 && (BASE..self.window_end()).contains(&address) {
                        let to = child.map(address, pte & WRITABLE != 0, pte & NO_EXECUTE == 0)?;
                        unsafe {
                            core::ptr::copy_nonoverlapping((pte & ADDRESS) as *const u8, to as *mut u8, PAGE as usize)
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// mmap: private memory, anonymous or a copy of part of an open file (nothing is shared or
    /// written back). `MAP_FIXED` places it at `address`, else the kernel chooses.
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
        let (anonymous, fixed) = (flags & 0x20 != 0, flags & 0x10 != 0);
        if pages == 0 || pages > PAGE_LIMIT as u64 || offset % PAGE != 0 || (fixed && address % PAGE != 0) {
            return EINVAL;
        }
        // what cannot fit is refused before anything is mapped: pages of a failed mapping would stay taken
        if !fixed && pages + pages / 512 + 4 > self.page_budget() {
            return ENOMEM;
        }
        // a file is read into the kernel first: that copy has to fit too
        if !anonymous && pages > self.page_budget() {
            return ENOMEM;
        }
        let content = if anonymous {
            Vec::new()
        } else {
            let Some(file) = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none()) else { return EBADF };
            if file.ranged.is_some() {
                let path = file.path.clone();
                match self.ask(Request::ReadAt(path, offset, length.min(PAGE_LIMIT as u64 * PAGE) as usize)) {
                    Ok(bytes) => bytes,
                    Err(_) => return EIO,
                }
            } else {
                let from = (offset as usize).min(file.data.len());
                let part = &file.data[from..file.data.len().min(from + length as usize)];
                let mut content = Vec::new();
                if content.try_reserve_exact(part.len()).is_err() {
                    return ENOMEM;
                }
                content.extend_from_slice(part);
                content
            }
        };
        let start = if fixed { address } else { self.next_mapping };
        if !fixed && start + pages * PAGE > self.map_limit {
            return ENOMEM; // the stack is above
        }
        let (write, execute) = (protection & 2 != 0, protection & 4 != 0);
        for i in 0..pages {
            let page = start + i * PAGE;
            if self.map(page, write, execute).is_err() {
                return ENOMEM;
            }
            if fixed {
                // a fixed mapping replaces what was there
                let Some(physical) = self.translate(page, false) else { return ENOMEM };
                unsafe { core::ptr::write_bytes(physical as *mut u8, 0, PAGE as usize) }
            }
        }
        if !content.is_empty() && self.copy_in(start, &content, write, execute).is_err() {
            return ENOMEM;
        }
        if !fixed {
            self.next_mapping += (pages + 1) * PAGE;
        }
        start as i64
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
            unsafe { *entry = (physical & ADDRESS) | PRESENT | USER | NO_EXECUTE }
        }
        Some(start)
    }

    /// Takes the pages of an alias away again.
    pub(super) fn drop_alias(&mut self, start: u64, pages: u64) {
        for i in 0..pages {
            let address = start + i * PAGE;
            if let Ok(Some(entry)) = self.entry(address, false) {
                // SAFETY: the entry of a page of the program's window; the frame belongs to another mapping
                unsafe {
                    *entry = 0;
                    core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags));
                }
            }
        }
    }

    /// mprotect: pages only become writable or executable here, never less.
    pub(super) fn protect(&mut self, address: u64, length: u64, protection: u64) -> i64 {
        if address % PAGE != 0 || length > 1 << 32 {
            return EINVAL;
        }
        let mut page = address;
        let Some(end) = address.checked_add(length.div_ceil(PAGE) * PAGE) else { return ENOMEM };
        while page < end {
            if !self.user_address(page) {
                return ENOMEM;
            }
            if protection & 6 != 0 && self.map(page, protection & 2 != 0, protection & 4 != 0).is_err() {
                return ENOMEM;
            }
            page += PAGE;
        }
        0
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
