//! A large guest's memory: one zeroed block of host memory at guest address 0, shown to the guest through nested page
//! tables of 2 MiB pages. Nothing else is mapped, so the guest cannot reach host memory.

use super::guestmem::Mem;
use super::space::Space;
use crate::vm::hv::leaf_entry;
use crate::vm::memory::Block;
use alloc::vec::Vec;

pub const HUGE: usize = 2 << 20;
/// Present, writable, user (nested page walks count as user accesses); in EPT: read, write, execute.
const ENTRY: u64 = 7;
const LARGE: u64 = 1 << 7;

// Every processor of the guest and the thread that serves its devices reach the RAM at once, as hardware would: the
// blocks live as long as the `Ram`, and the tables are never written after it is built.
unsafe impl Send for Ram {}
unsafe impl Sync for Ram {}

pub struct Ram {
    block: Block,
    /// Firmware: the guest's own copy, mapped so that it ends at 4 GiB.
    rom: Option<Block>,
    /// The firmware image as it was given.
    image: Vec<u8>,
    tables: Vec<Block>, // PML4, PDPT, page directories
}

impl Ram {
    /// `bytes` is a multiple of 2 MiB, at most 3 GiB.
    pub fn new(bytes: usize) -> Result<Ram, &'static str> {
        if bytes == 0 || bytes > 3 << 30 || bytes % HUGE != 0 {
            return Err("unsupported guest memory size");
        }
        let block = Block::aligned(bytes, HUGE)?;
        let mut tables = Vec::new();
        let (mut pml4, mut pdpt) = (Block::new(4096)?, Block::new(4096)?);
        pml4.write(0, pdpt.phys() | ENTRY);
        for directory in 0..bytes.div_ceil(1 << 30) {
            let mut table = Block::new(4096)?;
            for i in 0..512 {
                let at = (directory << 30) + i * HUGE;
                if at < bytes {
                    table.write(i * 8, block.phys() + at as u64 | leaf_entry() | LARGE);
                }
            }
            pdpt.write(directory * 8, table.phys() | ENTRY);
            tables.push(table);
        }
        tables.insert(0, pdpt);
        tables.insert(0, pml4);
        Ok(Ram { block, rom: None, image: Vec::new(), tables })
    }

    /// RAM as `new`, and a copy of the firmware `image` (at most 16 MiB) that ends at 4 GiB.
    pub fn with_rom(bytes: usize, image: &[u8]) -> Result<Ram, &'static str> {
        let mut ram = Ram::new(bytes)?;
        let size = image.len().next_multiple_of(HUGE);
        if image.is_empty() || size > 16 << 20 {
            return Err("bad firmware size");
        }
        let mut rom = Block::aligned(size, HUGE)?;
        rom.bytes()[size - image.len()..].copy_from_slice(image);
        ram.image.try_reserve_exact(image.len()).map_err(|_| "out of memory for the guest")?;
        ram.image.extend_from_slice(image);
        // the last GiB below 4 GiB, which RAM of at most 3 GiB never reaches
        let mut table = Block::new(4096)?;
        for (i, at) in (512 - size / HUGE..512).zip((0..size as u64).step_by(HUGE)) {
            table.write(i * 8, rom.phys() + at | leaf_entry() | LARGE);
        }
        ram.tables[1].write(3 * 8, table.phys() | ENTRY);
        ram.tables.push(table);
        ram.rom = Some(rom);
        Ok(ram)
    }

    /// The firmware region as at the start, whatever the guest wrote there. The RAM, which holds the firmware's
    /// variables, stays.
    pub fn restore_rom(&self) {
        if let Some(rom) = &self.rom {
            let rom = mapped(rom);
            rom.write(rom.len() - self.image.len(), &self.image);
        }
    }

    /// The guest's physical memory: RAM and firmware.
    pub fn space(&self) -> Space<'_> {
        let rom = self.rom.as_ref().map_or(Mem::EMPTY, mapped);
        Space { ram: self.mem(), rom }
    }

    pub fn root(&self) -> u64 {
        self.tables[0].phys()
    }

    /// The RAM while the guest and the other threads run.
    pub fn mem(&self) -> Mem<'_> {
        mapped(&self.block)
    }

    /// The RAM as long as nothing else has it: to load it before the machine starts.
    pub fn bytes(&mut self) -> &mut [u8] {
        self.block.bytes()
    }
}

fn mapped(block: &Block) -> Mem<'_> {
    let (start, length) = block.raw();
    // SAFETY: the block lives as long as the borrow, and nothing makes a reference to it while the machine is shared
    unsafe { Mem::raw(start, length) }
}
