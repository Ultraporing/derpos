//! A driver's memory in a program's address space (`dri.rs`): the frames are the driver's, the mapping is kept until
//! no page of it is mapped any more. Such pages (`DEVICE`) are shared with a child made by fork, not copied, and are
//! never freed with the program's own.

use super::space::leaf;
use super::*;

/// One mmap of a driver's file: where it lies, and what keeps its frames.
#[derive(Clone)]
pub(super) struct Device {
    start: u64,
    pages: u64,
    _mapping: Arc<dri::Mapping>,
}

const MAP_FIXED: u64 = 0x10;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
const ENOMEM: i64 = -12;

impl Process {
    fn device_page(&mut self, page: u64) -> bool {
        self.mapped(page).is_some_and(|entry| entry & DEVICE != 0)
    }

    pub(super) fn any_device_page(&mut self, start: u64, pages: u64) -> bool {
        !self.devices.is_empty() && (0..pages).any(|i| self.device_page(start + i * PAGE))
    }

    /// mmap's choice of an address, for the frames of `mapping`. MAP_FIXED replaces what is there.
    pub(super) fn map_device(&mut self, address: u64, flags: u64, protection: u64, mapping: dri::Mapping) -> i64 {
        let pages = mapping.frames.len() as u64;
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
        for (i, &frame) in mapping.frames.iter().enumerate() {
            let Ok(Some(entry)) = self.entry(start + i as u64 * PAGE, true) else {
                self.unmap(start, i as u64);
                return ENOMEM;
            };
            // SAFETY: an entry of this process's tables that maps nothing of its own
            unsafe { *entry = leaf(frame & ADDRESS, protection) | DEVICE }
        }
        self.flush_pages(start, pages);
        self.devices.push(Device { start, pages, _mapping: Arc::new(mapping) });
        start as i64
    }

    /// After pages were given back: mappings none of whose pages are left go.
    pub(super) fn sweep_devices(&mut self) {
        let mut devices = core::mem::take(&mut self.devices);
        devices.retain(|d| (0..d.pages).any(|i| self.device_page(d.start + i * PAGE)));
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
