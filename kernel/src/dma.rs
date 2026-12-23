//! Zeroed, page-aligned memory for device DMA: the device gets `phys`, the kernel uses `ptr`.

use alloc::alloc::{Layout, alloc_zeroed, dealloc};

pub struct Dma {
    ptr: *mut u8,
    layout: Layout,
}

unsafe impl Send for Dma {}

impl Dma {
    pub fn new(len: usize) -> Option<Dma> {
        Dma::aligned(len, 4096)
    }

    pub fn aligned(len: usize, align: usize) -> Option<Dma> {
        let layout = Layout::from_size_align(len, align).ok()?;
        let ptr = unsafe { alloc_zeroed(layout) };
        (!ptr.is_null()).then_some(Dma { ptr, layout })
    }

    /// The address a device is told.
    pub fn phys(&self) -> u64 {
        crate::phys::of(self.ptr)
    }

    /// Where the kernel reads and writes it.
    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }

    pub fn read32(&self, offset: usize) -> u32 {
        assert!(offset + 4 <= self.layout.size());
        unsafe { (self.ptr.add(offset) as *const u32).read_volatile() }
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
