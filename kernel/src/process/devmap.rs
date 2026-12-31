//! Memory that is not the program's own in its address space: a driver's (`dri.rs`) or a memfd's (`memfd.rs`). The
//! frames belong to their owner, the mapping is kept until no page of it is mapped any more. Such pages (`DEVICE`)
//! are shared with a child made by fork, not copied, and are never freed with the program's own.

use super::space::leaf;
use super::*;

pub(super) const DEVICE: u64 = 1 << 53; // a driver's frame, shared: never copied or freed with the program's
pub(super) const DEVICE_RO: u64 = 1 << 54; // of those, one that may never become writable
const CACHING: u64 = 1 << 3 | 1 << 4 | 1 << 7; // PWT, PCD, PAT of a 4 KiB page: `paging::caching_bits`

/// What a leaf entry keeps when its rights change: whose frame it is, and how a driver's frame is cached.
pub(super) fn kept_bits(entry: u64) -> u64 {
    let caching = if entry & DEVICE != 0 { CACHING } else { 0 };
    entry & (ALIAS | DEVICE | DEVICE_RO | caching)
}

pub(super) fn selftest() -> bool {
    // write-back, write-combining (PAT), uncached (PCD | PWT); a page of the program's own keeps none of them
    let kept = |mode: u64| kept_bits(DEVICE | mode | 1) == DEVICE | mode;
    kept(0) && kept(1 << 7) && kept(1 << 3 | 1 << 4) && kept_bits(1 << 3 | 1 << 4 | 1) == 0
}

/// Mappings of driver memory one program may have, as Linux's `vm.max_map_count`.
const MAPPINGS_MOST: usize = 65530;

/// One mmap of a driver's file: where it lies, and what keeps its frames.
#[derive(Clone)]
pub(super) struct Device {
    start: u64,
    pages: u64,
    _mapping: Arc<Backing>,
}

/// Holds the frames of a mapping while something else names them (a futex that is waited at).
pub(super) type Pin = Arc<dyn core::any::Any + Send + Sync>;

/// Who the frames of a mapping belong to.
pub(super) enum Backing {
    Driver(dri::Mapping),
    Memory(memfd::MemMapping),
}

impl Backing {
    fn frames(&self) -> &[u64] {
        match self {
            Backing::Driver(m) => &m.frames,
            Backing::Memory(m) => &m.frames,
        }
    }
}

/// The page table bits for the caching in the low bits of a driver's frame; plain memory has none.
fn cached(frame: u64) -> u64 {
    #[cfg(feature = "linux-drivers")]
    return crate::paging::caching_bits(frame & 3);
    #[cfg(not(feature = "linux-drivers"))]
    let _ = frame;
    #[cfg(not(feature = "linux-drivers"))]
    0
}

const MAP_FIXED: u64 = 0x10;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
const ENOMEM: i64 = -12;

impl Process {
    /// What holds the frames of the mapping at `address`: the latest one there.
    pub(super) fn pin_of(&self, address: u64) -> Option<Pin> {
        let device = self.devices.iter().rev().find(|d| (d.start..d.start + d.pages * PAGE).contains(&address))?;
        Some(match &*device._mapping {
            // the file, not the mapping: an unmapped one does not count for F_SEAL_WRITE
            Backing::Memory(mapping) => mapping.file(),
            Backing::Driver(_) => device._mapping.clone(),
        })
    }

    fn device_page(&mut self, page: u64) -> bool {
        self.mapped(page).is_some_and(|entry| entry & DEVICE != 0)
    }

    /// The pages of all mappings, counted whole while any page of them is left.
    pub(super) fn device_pages(&self) -> u64 {
        self.devices.iter().map(|d| d.pages).sum()
    }

    /// Room for a mapping of `pages` pages: all mappings of driver memory together stay within the program's memory
    /// limit, as their tables and the drivers' records are its memory too. Those a `MAP_FIXED` mapping at `address`
    /// replaces whole do not count.
    pub(super) fn may_map_device(&mut self, address: u64, flags: u64, pages: u64) -> bool {
        let (mut count, mut held) = (self.devices.len(), self.device_pages());
        if flags & MAP_FIXED != 0 && self.page_range(address, pages.saturating_mul(PAGE)).is_some() {
            let replaced = address..address + pages * PAGE;
            let devices = core::mem::take(&mut self.devices);
            for d in &devices {
                let touched = d.start < replaced.end && d.start + d.pages * PAGE > replaced.start;
                let stays = (0..d.pages)
                    .map(|i| d.start + i * PAGE)
                    .any(|page| !replaced.contains(&page) && self.device_page(page));
                if touched && !stays {
                    (count, held) = (count - 1, held - d.pages);
                }
            }
            self.devices = devices;
        }
        count < MAPPINGS_MOST && held.saturating_add(pages) <= crate::limits::program_pages() as u64
    }

    /// Is a page of the range driver memory that may never be writable (the file was not)?
    pub(super) fn any_read_only_device_page(&mut self, start: u64, pages: u64) -> bool {
        !self.devices.is_empty()
            && (0..pages).any(|i| self.mapped(start + i * PAGE).is_some_and(|e| e & DEVICE_RO != 0))
    }

    pub(super) fn any_device_page(&mut self, start: u64, pages: u64) -> bool {
        !self.devices.is_empty() && (0..pages).any(|i| self.device_page(start + i * PAGE))
    }

    /// mmap's choice of an address, for the frames of `mapping`. MAP_FIXED replaces what is there.
    pub(super) fn map_device(
        &mut self,
        address: u64,
        flags: u64,
        protection: u64,
        may_write: bool,
        mapping: Backing,
    ) -> i64 {
        let pages = mapping.frames().len() as u64;
        // again: another thread may have mapped while the driver was asked
        if !self.may_map_device(address, flags, pages) || self.devices.try_reserve(1).is_err() {
            return ENOMEM;
        }
        let rights = if may_write { DEVICE } else { DEVICE | DEVICE_RO };
        let exact = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
        let start = if exact {
            if self.page_range(address, pages * PAGE).is_none() {
                return EINVAL;
            }
            if flags & MAP_FIXED_NOREPLACE != 0 && !self.vacant(address, pages) {
                return EEXIST;
            }
            if !self.release(address, pages) {
                return ENOMEM;
            }
            self.space.carve(address, address + pages * PAGE);
            address
        } else {
            let free = address != 0 && self.page_range(address, pages * PAGE).is_some() && self.vacant(address, pages);
            if free {
                self.space.carve(address, address + pages * PAGE);
                address
            } else {
                match self.place(pages, 1) {
                    Some(start) => start,
                    None => return ENOMEM,
                }
            }
        };
        for (i, &frame) in mapping.frames().iter().enumerate() {
            let Ok(Some(entry)) = self.entry(start + i as u64 * PAGE, true) else {
                self.unmap(start, i as u64);
                return ENOMEM;
            };
            // SAFETY: an entry of this process's tables that maps nothing of its own
            // a driver's frame may carry how it is to be cached (lx/gpu/chardev.c)
            unsafe { *entry = leaf(frame & ADDRESS, protection) | rights | cached(frame) }
        }
        self.flush_pages(start, pages);
        self.devices.push(Device { start, pages, _mapping: Arc::new(mapping) });
        start as i64
    }

    /// After the pages from `start` were given back: mappings there none of whose pages are left go.
    pub(super) fn sweep_devices(&mut self, start: u64, pages: u64) {
        let end = start + pages * PAGE;
        let mut devices = core::mem::take(&mut self.devices);
        devices.retain(|d| {
            d.start >= end
                || d.start + d.pages * PAGE <= start
                || (0..d.pages).any(|i| self.device_page(d.start + i * PAGE))
        });
        self.devices = devices;
    }

    /// The program's last thread ends: the pages go before the frames can be used for something else.
    pub(super) fn drop_devices(&mut self) {
        for device in core::mem::take(&mut self.devices) {
            for i in 0..device.pages {
                let page = device.start + i * PAGE;
                if self.device_page(page)
                    && let Ok(Some(entry)) = self.entry(page, false)
                {
                    // SAFETY: the entry just looked at
                    unsafe { *entry = 0 }
                }
            }
            self.flush_pages(device.start, device.pages);
        }
    }
}
