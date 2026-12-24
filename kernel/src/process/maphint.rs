//! Address hints of mmap: a program may say where it would like its new memory. A hint is followed if nothing is there
//! and it lies where mappings may; `MAP_FIXED_NOREPLACE` asks for that address or nothing.

use super::*;

/// Nothing is put into the first 64 KiB of the window: a null pointer with an offset must stay a fault.
const LOWEST: u64 = 0x1_0000;

impl Process {
    /// `pages` of new zeroed memory at `hint` (rounded down to a page), if all of that is free, below the stack and
    /// outside the room of the heap. A program that is not position independent has its low window too.
    pub(super) fn allocate_at(&mut self, hint: u64, pages: u64, protection: u64) -> Option<u64> {
        let start = hint & !(PAGE - 1);
        let end = start.checked_add(pages.checked_mul(PAGE)?)?;
        let heap = start < self.brk_limit && end > (self.brk & !(PAGE - 1));
        let low = self.low && start >= LOW_START && end <= mem::low_end();
        let high = start >= BASE + LOWEST && end <= self.map_limit;
        if !(low || high) || heap {
            return None;
        }
        if pages + pages / 512 + 4 > self.page_budget() || !self.vacant(start, pages) {
            return None;
        }
        if !self.fill(start, pages, protection) {
            return None;
        }
        self.space.carve(start, end);
        Some(start)
    }

    /// `MAP_FIXED_NOREPLACE`.
    pub(super) fn map_exactly(&mut self, address: u64, pages: u64, protection: u64) -> Result<u64, i64> {
        if address % PAGE != 0 {
            return Err(EINVAL);
        }
        if let Some(start) = self.allocate_at(address, pages, protection) {
            return Ok(start);
        }
        let taken = self.page_range(address, pages * PAGE).is_some() && !self.vacant(address, pages);
        Err(if taken { EEXIST } else { ENOMEM })
    }
}
