//! Zeroed, page-aligned memory for device DMA (identity mapped).

use alloc::alloc::{Layout, alloc_zeroed, dealloc};

pub struct Dma {
    ptr: *mut u8,
    layout: Layout,
}

unsafe impl Send for Dma {}

impl Dma {
    pub fn new(len: usize) -> Option<Dma> {
        let layout = Layout::from_size_align(len, 4096).ok()?;
        let ptr = unsafe { alloc_zeroed(layout) };
        (!ptr.is_null()).then_some(Dma { ptr, layout })
    }

    pub fn addr(&self) -> u64 {
        self.ptr as u64
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }

    pub fn write32(&mut self, offset: usize, value: u32) {
        assert!(offset + 4 <= self.layout.size());
        unsafe { (self.ptr.add(offset) as *mut u32).write_volatile(value) }
    }
}

impl Drop for Dma {
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr, self.layout) }
    }
}
