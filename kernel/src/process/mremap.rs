//! mremap: a program's mapping shrinks, or grows by moving to a new range.

use super::*;

impl Process {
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
        self.invalidating(old, have, |p| {
            for i in 0..have {
                let (from, to) = (p.leaf_of(old + i * PAGE)?, p.leaf_of(start + i * PAGE)?);
                // SAFETY: entries of this process's tables; the destination maps nothing
                unsafe { (*to, *from) = (*from, retired) }
            }
            p.flush_pages(old, have);
            Some(())
        })?;
        self.reuse_range(old, have);
        Some(start)
    }
}
