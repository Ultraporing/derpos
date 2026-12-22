//! `VirtualAlloc` and its family, `GlobalAlloc`/`LocalAlloc` and the memory status.
//!
//! `VirtualFree` gives the memory back, `VirtualProtect` sets the rights. The `PAGE_*` value a program asked for is
//! kept aside, so that `VirtualQuery` answers as on Windows.

use super::*;
use crate::process::{END, PAGE_LIMIT};
use alloc::collections::BTreeMap;

const MEM_COMMIT: u64 = 0x1000;
const MEM_RESERVE: u64 = 0x2000;
const MEM_DECOMMIT: u64 = 0x4000;
const MEM_RELEASE: u64 = 0x8000;
const MEM_FREE: u32 = 0x10000;
const MEM_RESERVED: u32 = 0x2000;
const MEM_PRIVATE: u32 = 0x2_0000;
const MEM_IMAGE: u32 = 0x100_0000;
/// The most allocations and single pages with rights of their own that are remembered.
const KEPT: usize = 1 << 16;
/// Allocations start at multiples of this many pages (64 KiB).
const GRANULE: usize = 16;
/// How far `VirtualQuery` looks for the end of a region outside the allocations.
const SCAN: u64 = 1 << 16;

/// One `VirtualAlloc`.
struct Region {
    allocation: u32, // the protection it was made with
    pages: Vec<u32>, // the protection asked for, page by page; 0: decommitted
}

#[derive(Default)]
pub(super) struct Regions {
    regions: BTreeMap<u64, Region>,
    others: BTreeMap<u64, u32>, // pages outside them (the image, stacks) whose protection was changed
}

impl Regions {
    /// The allocation that holds the page: its start and the page's number in it.
    fn find(&self, page: u64) -> Option<(u64, usize)> {
        let (&base, region) = self.regions.range(..=page).next_back()?;
        let index = ((page - base) / PAGE) as usize;
        (index < region.pages.len()).then_some((base, index))
    }
}

/// The `mmap` rights of a `PAGE_*` value.
pub(super) fn rights(protect: u64) -> Option<u64> {
    Some(match protect & 0xFF {
        0x01 => 0,
        0x02 => 1,
        0x04 | 0x08 => 3,
        0x10 => 4,
        0x20 => 5,
        0x40 | 0x80 => 7,
        _ => return None,
    })
}

impl Process {
    fn fail_with(&mut self, error: u32) -> Done {
        self.set_error(error);
        Done::Return(0)
    }

    /// The protection of a mapped page as the program knows it.
    fn protection_of(&mut self, page: u64) -> Option<u32> {
        if let Some((base, i)) = self.winx.memory.find(page) {
            let region = &self.winx.memory.regions[&base];
            return Some(region.pages[i]).filter(|&p| p != 0);
        }
        let mapped = self.page_protection(page)?;
        Some(self.winx.memory.others.get(&page).copied().unwrap_or(mapped))
    }

    fn virtual_alloc(&mut self, address: u64, size: u64, kind: u64, protect: u64) -> Done {
        let Some(bits) = rights(protect) else { return self.fail_with(87) };
        if size == 0 || size > PAGE_LIMIT as u64 * PAGE || kind & (MEM_COMMIT | MEM_RESERVE) == 0 {
            return self.fail_with(if size > 0 { 8 } else { 87 });
        }
        let protect = protect as u32 & 0xFF;
        if address == 0 {
            let count = size.div_ceil(PAGE) as usize;
            let Some(start) = self.allocate(count as u64, GRANULE as u64, bits) else { return self.fail_with(8) };
            if self.winx.memory.regions.len() < KEPT {
                let pages = alloc::vec![protect; count];
                self.winx.memory.regions.insert(start, Region { allocation: protect, pages });
            }
            return Done::Return(start);
        }
        // committing inside what was reserved before: the pages are there already
        let first = address & !(PAGE - 1);
        let count = (address - first).saturating_add(size).div_ceil(PAGE) as usize;
        let inside = self.winx.memory.find(first).filter(|(base, i)| {
            let region = &self.winx.memory.regions[base];
            i + count <= region.pages.len()
        });
        let Some((base, i)) = inside else { return self.fail_with(487) };
        if !self.commit(first, count as u64, bits) {
            return self.fail_with(8);
        }
        if let Some(region) = self.winx.memory.regions.get_mut(&base) {
            region.pages[i..i + count].fill(protect);
        }
        Done::Return(first)
    }

    fn virtual_free(&mut self, address: u64, size: u64, kind: u64) -> Done {
        let found = self.winx.memory.find(address & !(PAGE - 1));
        if kind == MEM_RELEASE {
            let Some((base, _)) = found.filter(|&(base, _)| base == address && size == 0) else {
                return self.fail_with(487);
            };
            let pages = self.winx.memory.regions[&base].pages.len();
            if !self.unmap(base, pages as u64) {
                return self.fail_with(8);
            }
            self.winx.memory.regions.remove(&base);
            Done::Return(1)
        } else if kind == MEM_DECOMMIT {
            // the memory goes back, the addresses stay reserved; what is committed again starts as zeros
            let Some((base, i)) = found else { return self.fail_with(487) };
            let pages = self.winx.memory.regions[&base].pages.len();
            let asked = (address % PAGE).saturating_add(size).div_ceil(PAGE) as usize;
            let count = if size == 0 { pages - i } else { asked.min(pages - i) };
            if !self.release(base + i as u64 * PAGE, count as u64) {
                return self.fail_with(8);
            }
            if let Some(region) = self.winx.memory.regions.get_mut(&base) {
                region.pages[i..i + count].fill(0);
            }
            Done::Return(1)
        } else {
            self.fail_with(87)
        }
    }

    fn virtual_protect(&mut self, address: u64, size: u64, protect: u64, old: u64) -> Done {
        let Some(bits) = rights(protect) else { return self.fail_with(87) };
        if !self.accessible(old, 4, true) {
            return self.fail_with(998);
        }
        let first = address & !(PAGE - 1);
        let Some(end) = address.checked_add(size.max(1)).filter(|&e| e <= END && size <= 1 << 30) else {
            return self.fail_with(487);
        };
        let count = (end - first).div_ceil(PAGE);
        if (0..count).any(|i| self.protection_of(first + i * PAGE).is_none()) {
            return self.fail_with(487);
        }
        let before = self.protection_of(first).unwrap_or(1);
        // before the rights change: `old` may lie in the range
        self.store_dword(old, before);
        if self.protect(first, count * PAGE, bits) != 0 {
            return self.fail_with(487);
        }
        for i in 0..count {
            let page = first + i * PAGE;
            let protect = protect as u32 & 0xFF;
            match self.winx.memory.find(page) {
                Some((base, n)) => {
                    if let Some(region) = self.winx.memory.regions.get_mut(&base) {
                        region.pages[n] = protect;
                    }
                }
                None if self.winx.memory.others.len() < KEPT => {
                    self.winx.memory.others.insert(page, protect);
                }
                None => {}
            }
        }
        Done::Return(1)
    }

    /// `VirtualQuery`: a `MEMORY_BASIC_INFORMATION` of 48 bytes.
    fn virtual_query(&mut self, address: u64, out: u64, length: u64) -> Done {
        if address >= END {
            return self.fail_with(87);
        }
        if length < 48 || !self.accessible(out, 48, true) {
            return self.fail_with(24);
        }
        let page = address & !(PAGE - 1);
        // allocation base, its protection, size, state, protection, type
        // outside the window of programs there is nothing: one free region up to it
        let beyond = !self.user_address(page);
        let (base, allocation, size, state, protect, kind) = match self.winx.memory.find(page) {
            _ if beyond => (0, 0, if page < BASE { BASE - page } else { END - page }, MEM_FREE, 1, 0),
            Some((base, i)) => {
                let region = &self.winx.memory.regions[&base];
                let same = region.pages[i..].iter().take_while(|&&p| p == region.pages[i]).count();
                let state = if region.pages[i] == 0 { MEM_RESERVED } else { MEM_COMMIT as u32 };
                (base, region.allocation, same as u64 * PAGE, state, region.pages[i], MEM_PRIVATE)
            }
            None => {
                let protect = self.protection_of(page);
                let mut count = 1;
                while count < SCAN
                    && self.winx.memory.find(page + count * PAGE).is_none()
                    && self.protection_of(page + count * PAGE) == protect
                {
                    count += 1;
                }
                match protect {
                    None => (0, 0, count * PAGE, MEM_FREE, 1, 0),
                    Some(protect) => {
                        let image = (IMAGE..IMAGE + STUBS).contains(&page);
                        let modules = self.winx.dlls.iter().map(|d| d.base).chain([IMAGE]);
                        let module = modules.filter(|&m| m <= page).max().filter(|_| image);
                        let kind = if image { MEM_IMAGE } else { MEM_PRIVATE };
                        (module.unwrap_or(page), protect, count * PAGE, MEM_COMMIT as u32, protect, kind)
                    }
                }
            }
        };
        let mut info = [0u8; 48];
        info[0..8].copy_from_slice(&page.to_le_bytes());
        info[8..16].copy_from_slice(&base.to_le_bytes());
        info[16..20].copy_from_slice(&allocation.to_le_bytes());
        info[24..32].copy_from_slice(&size.to_le_bytes());
        info[32..36].copy_from_slice(&state.to_le_bytes());
        info[36..40].copy_from_slice(&protect.to_le_bytes());
        info[40..44].copy_from_slice(&kind.to_le_bytes());
        // SAFETY: just checked
        unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), out as *mut u8, 48) }
        Done::Return(48)
    }

    /// `GlobalMemoryStatusEx`: a `MEMORYSTATUSEX` of 64 bytes, the first field its length.
    fn memory_status(&mut self, out: u64) -> Done {
        if !self.accessible(out, 64, true) || self.peek32(out) != 64 {
            return self.fail_with(87);
        }
        let (free, total) = crate::mem::stats();
        let (free, total) = (free as u64, (total as u64).max(1));
        // a program gets no more than PAGE_LIMIT pages: what is promised beyond that would fail
        let left = (PAGE_LIMIT.saturating_sub(self.pages.len()) as u64 * PAGE).min(free);
        let load = (total - free.min(total)) * 100 / total;
        self.store_dword(out.wrapping_add(4), load as u32);
        for (i, value) in [total, left, total, left, END, left, 0].into_iter().enumerate() {
            self.store_qword(out.wrapping_add(8 + i as u64 * 8), value);
        }
        Done::Return(1)
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "VirtualAlloc" => p.virtual_alloc(a[0], a[1], a[2], a[3]),
        "VirtualFree" => p.virtual_free(a[0], a[1], a[2]),
        "VirtualProtect" => p.virtual_protect(a[0], a[1], a[2], a[3]),
        "VirtualQuery" => p.virtual_query(a[0], a[1], a[2]),
        // GlobalAlloc(flags, size): the handle is the memory itself, fresh memory is zero
        "GlobalAlloc" | "LocalAlloc" => Done::Return(p.heap_alloc(a[1])),
        "GlobalLock" | "LocalLock" => Done::Return(a[0]),
        "GlobalUnlock" | "LocalUnlock" => Done::Return(1),
        "GlobalSize" | "LocalSize" => Done::Return(if a[0] == 0 { 0 } else { p.peek64(a[0].wrapping_sub(16)) }),
        "GlobalFree" | "LocalFree" => Done::Return(0),
        "GlobalMemoryStatusEx" => p.memory_status(a[0]),
        _ => Done::Next,
    }
}
