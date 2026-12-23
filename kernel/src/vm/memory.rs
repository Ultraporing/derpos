//! A guest's memory: one block of host memory, and the nested page tables that show it at guest address 0.

use crate::phys;
use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::vec::Vec;

const PAGE: usize = 4096;
/// Present, writable, user: nested page walks count as user accesses.
const ENTRY: u64 = 7;
const LIMIT: usize = 256 << 20;

/// A zeroed, page aligned block that is freed with its owner.
pub struct Block {
    start: *mut u8,
    layout: Layout,
}

// A block owns its memory, which no thread has a claim on.
unsafe impl Send for Block {}

impl Block {
    pub fn new(bytes: usize) -> Result<Block, &'static str> {
        Block::aligned(bytes, PAGE)
    }

    pub fn aligned(bytes: usize, align: usize) -> Result<Block, &'static str> {
        let layout = Layout::from_size_align(bytes.max(1), align).map_err(|_| "bad size")?;
        let start = unsafe { alloc_zeroed(layout) };
        if start.is_null() {
            return Err("out of memory for the guest");
        }
        Ok(Block { start, layout })
    }

    /// The address for the processor's tables and `vmrun`.
    pub fn phys(&self) -> u64 {
        phys::of(self.start)
    }

    /// Where the kernel reads and writes it.
    pub fn virt(&self) -> u64 {
        self.start as u64
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.start, self.layout.size()) }
    }

    /// Memory a guest runs on: the guest writes it while the host does, so the host takes what it reads as hostile and
    /// checks only its own copies. No reference is kept across an entry of the block's owner.
    #[allow(clippy::mut_from_ref)]
    pub fn shared(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.start, self.layout.size()) }
    }

    pub fn write<T: Copy>(&mut self, offset: usize, value: T) {
        assert!(offset + size_of::<T>() <= self.layout.size());
        unsafe { self.start.add(offset).cast::<T>().write_volatile(value) }
    }

    pub fn read<T: Copy>(&self, offset: usize) -> T {
        assert!(offset + size_of::<T>() <= self.layout.size());
        unsafe { self.start.add(offset).cast::<T>().read_volatile() }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { dealloc(self.start, self.layout) }
    }
}

pub struct Memory {
    ram: Block,
    tables: Vec<Block>, // the root first
}

impl Memory {
    pub fn new(bytes: usize) -> Result<Memory, &'static str> {
        if bytes == 0 || bytes > LIMIT || bytes % PAGE != 0 {
            return Err("unsupported guest memory size");
        }
        let mut memory = Memory { ram: Block::new(bytes)?, tables: Vec::new() };
        memory.tables.push(Block::new(PAGE)?);
        for offset in (0..bytes).step_by(PAGE) {
            let page = memory.ram.phys() + offset as u64;
            memory.map(offset as u64, page)?;
        }
        Ok(memory)
    }

    fn map(&mut self, guest: u64, host: u64) -> Result<(), &'static str> {
        let mut table = self.tables[0].phys();
        for shift in [39, 30, 21] {
            let entry = phys::ptr::<u64>(table).wrapping_add((guest >> shift & 511) as usize);
            if unsafe { entry.read() } == 0 {
                let next = Block::new(PAGE)?;
                unsafe { entry.write(next.phys() | ENTRY) }
                self.tables.push(next);
            }
            table = unsafe { entry.read() } & !0xFFF;
        }
        unsafe { phys::ptr::<u64>(table).add((guest >> 12 & 511) as usize).write(host | ENTRY) }
        Ok(())
    }

    /// Shows the guest page at `guest` from the host page at `host`, or from the guest's own RAM again.
    pub fn remap(&mut self, guest: u64, host: Option<u64>) {
        let target = host.unwrap_or(self.ram.phys() + guest);
        let _ = self.map(guest, target);
    }

    /// Shows the guest page at `guest` from another page of the guest's own RAM (`offset`; ignored outside of it).
    pub fn alias(&mut self, guest: u64, offset: usize) {
        if offset % PAGE == 0 && offset.checked_add(PAGE).is_some_and(|end| end <= self.ram.layout.size()) {
            let _ = self.map(guest, self.ram.phys() + offset as u64);
        }
    }

    pub fn root(&self) -> u64 {
        self.tables[0].phys()
    }

    pub fn ram(&mut self) -> &mut [u8] {
        self.ram.bytes()
    }
}
