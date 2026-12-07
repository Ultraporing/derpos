//! Accessors of the inode record.

use super::*;

impl Node {
    pub(super) fn mode(&self) -> u16 {
        rd16(&self.raw, 0)
    }
    pub(super) fn kind(&self) -> u16 {
        self.mode() & TYPE_MASK
    }
    pub(super) fn size(&self) -> u64 {
        rd32(&self.raw, 4) as u64 | (rd32(&self.raw, 0x6C) as u64) << 32
    }
    pub(super) fn set_size(&mut self, size: u64) {
        wr32(&mut self.raw, 4, size as u32);
        wr32(&mut self.raw, 0x6C, (size >> 32) as u32);
    }
    pub(super) fn links(&self) -> u16 {
        rd16(&self.raw, 0x1A)
    }
    pub(super) fn set_links(&mut self, links: u16) {
        wr16(&mut self.raw, 0x1A, links);
    }
    pub(super) fn flags(&self) -> u32 {
        rd32(&self.raw, 0x20)
    }
    pub(super) fn set_flags(&mut self, flags: u32) {
        wr32(&mut self.raw, 0x20, flags);
    }
    pub(super) fn generation(&self) -> u32 {
        rd32(&self.raw, 0x64)
    }
    pub(super) fn xattr_block(&self) -> u64 {
        rd32(&self.raw, 0x68) as u64 | (rd16(&self.raw, 0x76) as u64) << 32
    }
    /// Sets i_blocks from a count of filesystem blocks.
    pub(super) fn set_blocks(&mut self, blocks: u64, block_size: usize) {
        let sectors = blocks * (block_size / 512) as u64;
        let flags = self.flags() & !HUGE_FILE;
        self.set_flags(flags);
        wr32(&mut self.raw, 0x1C, sectors as u32);
        wr16(&mut self.raw, 0x74, (sectors >> 32) as u16);
    }
    /// ctime and mtime.
    pub(super) fn touch(&mut self, time: u32, modified: bool) {
        wr32(&mut self.raw, 0x0C, time);
        if modified {
            wr32(&mut self.raw, 0x10, time);
        }
        let extra = if self.raw.len() > 128 { rd16(&self.raw, 0x80) as usize } else { 0 };
        if extra >= 8 && 0x88 <= self.raw.len() {
            wr32(&mut self.raw, 0x84, 0);
        }
        if modified && extra >= 12 && 0x8C <= self.raw.len() {
            wr32(&mut self.raw, 0x88, 0);
        }
    }
}
