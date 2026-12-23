//! A large guest's memory: one zeroed block of host memory at guest address 0, shown to the guest through nested page
//! tables of 2 MiB pages. Nothing else is mapped, so the guest cannot reach host memory.

use crate::vm::memory::Block;
use alloc::vec::Vec;

pub const HUGE: usize = 2 << 20;
/// Present, writable, user: nested page walks count as user accesses.
const ENTRY: u64 = 7;
const LARGE: u64 = 1 << 7;

pub struct Ram {
    block: Block,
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
                    table.write(i * 8, block.phys() + at as u64 | ENTRY | LARGE);
                }
            }
            pdpt.write(directory * 8, table.phys() | ENTRY);
            tables.push(table);
        }
        tables.insert(0, pdpt);
        tables.insert(0, pml4);
        Ok(Ram { block, tables })
    }

    pub fn root(&self) -> u64 {
        self.tables[0].phys()
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        self.block.bytes()
    }
}
