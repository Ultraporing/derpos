//! The extended memory manager (XMS 2.0, what HIMEM.SYS gives): DOS extenders and games ask for blocks of memory above
//! 1 MiB, lock them for their linear address and copy between them and conventional memory. The memory is the
//! guest's own RAM above the high memory area; the A20 line is always on. INT 15h AH=87h (block move) is here too.

use super::{BIOS, Dos, EXTENDED_KB, Host};
use crate::vm::Reg;
use alloc::vec::Vec;

/// The far entry point (the call goes through a VMMCALL at `ENTRY + 5`, then `retf`).
pub(super) const ENTRY: u16 = 0x810;
/// The pool starts behind the high memory area (64 KiB - 16 bytes; rounded up).
const POOL: usize = 0x11_0000;
const MAX_HANDLES: usize = 64;

#[derive(Clone, Copy)]
struct Block {
    handle: u16,
    base: usize,
    kb: usize,
    locks: u8,
}

#[derive(Default)]
pub struct Xms {
    blocks: Vec<Block>,
    next: u16,
    hma_taken: bool,
}

impl Xms {
    pub fn used(&self) -> bool {
        !self.blocks.is_empty()
    }

    fn end() -> usize {
        0x10_0000 + EXTENDED_KB * 1024
    }

    /// The gaps between blocks, as (base, size in KiB).
    fn gaps(&self) -> Vec<(usize, usize)> {
        let mut sorted: Vec<&Block> = self.blocks.iter().collect();
        sorted.sort_by_key(|b| b.base);
        let mut gaps = Vec::new();
        let mut at = POOL;
        for b in sorted {
            if b.base > at {
                gaps.push((at, (b.base - at) / 1024));
            }
            at = b.base + b.kb * 1024;
        }
        if Self::end() > at {
            gaps.push((at, (Self::end() - at) / 1024));
        }
        gaps
    }

    fn largest(&self) -> usize {
        self.gaps().iter().map(|g| g.1).max().unwrap_or(0)
    }

    fn free(&self) -> usize {
        self.gaps().iter().map(|g| g.1).sum()
    }

    fn allocate(&mut self, kb: usize) -> Option<u16> {
        if self.blocks.len() >= MAX_HANDLES {
            return None;
        }
        let base = self.gaps().into_iter().find(|g| g.1 >= kb)?.0;
        self.next = self.next.wrapping_add(1).max(1);
        while self.blocks.iter().any(|b| b.handle == self.next) {
            self.next = self.next.wrapping_add(1).max(1);
        }
        self.blocks.push(Block { handle: self.next, base, kb, locks: 0 });
        Some(self.next)
    }

    /// A block for the DPMI host: (handle, linear address). Rounded up to whole KiB.
    pub(super) fn take(&mut self, bytes: usize) -> Option<(u16, usize)> {
        let handle = self.allocate(bytes.div_ceil(1024).max(1))?;
        Some((handle, self.blocks[self.find(handle)?].base))
    }

    pub(super) fn release(&mut self, handle: u16) {
        self.blocks.retain(|b| b.handle != handle);
    }

    pub(super) fn free_bytes(&self) -> usize {
        self.largest() * 1024
    }

    fn find(&self, handle: u16) -> Option<usize> {
        self.blocks.iter().position(|b| b.handle == handle)
    }
}

// error codes
const NOT_IMPLEMENTED: u8 = 0x80;
const HMA_IN_USE: u8 = 0x91;
const NO_MEMORY: u8 = 0xA0;
const NO_HANDLES: u8 = 0xA1;
const BAD_HANDLE: u8 = 0xA2;
const BAD_SOURCE: u8 = 0xA3;
const BAD_DESTINATION: u8 = 0xA5;
const BAD_LENGTH: u8 = 0xA7;
const LOCKED: u8 = 0xAB;
const NOT_LOCKED: u8 = 0xAA;

impl<H: Host> Dos<H> {
    fn xms_fail(&mut self, code: u8) {
        self.put(Reg::Ax, 0);
        let bx = self.reg(Reg::Bx);
        self.put(Reg::Bx, bx & 0xFF00 | code as u16);
    }

    fn xms_ok(&mut self) {
        self.put(Reg::Ax, 1);
    }

    /// INT 2Fh, the multiplex: is there an XMS driver, and where is it.
    pub(super) fn multiplex(&mut self) {
        match self.reg(Reg::Ax) {
            0x4300 => self.set_al(0x80),
            0x1687 => self.dpmi_detect(),
            // MSCDEX: the number of CD-ROM drives and the first one (D: is 3), a drive check, the version
            0x1500 => {
                let has = self.host.has_cd();
                self.put(Reg::Bx, has as u16);
                self.put(Reg::Cx, 3);
            }
            0x150B => {
                let is_cd = self.host.has_cd() && self.reg(Reg::Cx) == 3;
                self.put(Reg::Bx, 0xADAD);
                self.put(Reg::Ax, is_cd as u16);
            }
            0x150C => {
                self.put(Reg::Bx, 0x020A);
            }
            0x4310 => {
                self.put(Reg::Es, BIOS);
                self.put(Reg::Bx, ENTRY);
            }
            _ => {}
        }
    }

    /// A call to the XMS entry point.
    pub(super) fn xms_call(&mut self) {
        match self.ah() {
            0x00 => {
                self.put(Reg::Ax, 0x0200); // XMS 2.00
                self.put(Reg::Bx, 0x0200);
                self.put(Reg::Dx, 1); // the HMA exists
            }
            0x01 => {
                if self.xms.hma_taken {
                    self.xms_fail(HMA_IN_USE);
                } else {
                    self.xms.hma_taken = true;
                    self.xms_ok();
                }
            }
            0x02 => {
                if self.xms.hma_taken {
                    self.xms.hma_taken = false;
                    self.xms_ok();
                } else {
                    self.xms_fail(0x93); // the HMA was not allocated
                }
            }
            0x03..=0x06 => self.xms_ok(), // the A20 line is always on
            0x07 => {
                self.put(Reg::Ax, 1);
                self.xms_ok();
            }
            0x08 => {
                let (largest, total) = (self.xms.largest(), self.xms.free());
                self.put(Reg::Ax, largest.min(0xFFFF) as u16);
                self.put(Reg::Dx, total.min(0xFFFF) as u16);
                let bx = self.reg(Reg::Bx);
                self.put(Reg::Bx, bx & 0xFF00);
            }
            0x09 => {
                let kb = self.reg(Reg::Dx) as usize;
                if kb > self.xms.largest() {
                    return self.xms_fail(NO_MEMORY);
                }
                match self.xms.allocate(kb) {
                    Some(handle) => {
                        self.xms_ok();
                        self.put(Reg::Dx, handle);
                    }
                    None => self.xms_fail(NO_HANDLES),
                }
            }
            0x0A => {
                let handle = self.reg(Reg::Dx);
                match self.xms.find(handle) {
                    Some(i) if self.xms.blocks[i].locks == 0 => {
                        self.xms.blocks.remove(i);
                        self.xms_ok();
                    }
                    Some(_) => self.xms_fail(LOCKED),
                    None => self.xms_fail(BAD_HANDLE),
                }
            }
            0x0B => self.xms_move(),
            0x0C => {
                let handle = self.reg(Reg::Dx);
                match self.xms.find(handle) {
                    Some(i) => {
                        let b = &mut self.xms.blocks[i];
                        b.locks = b.locks.saturating_add(1);
                        let base = b.base as u32;
                        self.xms_ok();
                        self.put(Reg::Dx, (base >> 16) as u16);
                        self.put(Reg::Bx, base as u16);
                    }
                    None => self.xms_fail(BAD_HANDLE),
                }
            }
            0x0D => {
                let handle = self.reg(Reg::Dx);
                match self.xms.find(handle) {
                    Some(i) if self.xms.blocks[i].locks > 0 => {
                        self.xms.blocks[i].locks -= 1;
                        self.xms_ok();
                    }
                    Some(_) => self.xms_fail(NOT_LOCKED),
                    None => self.xms_fail(BAD_HANDLE),
                }
            }
            0x0E => {
                let handle = self.reg(Reg::Dx);
                match self.xms.find(handle) {
                    Some(i) => {
                        let b = self.xms.blocks[i];
                        self.xms_ok();
                        let free_handles = (MAX_HANDLES - self.xms.blocks.len()) as u16;
                        self.put(Reg::Bx, (b.locks as u16) << 8 | free_handles & 0xFF);
                        self.put(Reg::Dx, b.kb as u16);
                    }
                    None => self.xms_fail(BAD_HANDLE),
                }
            }
            0x0F => {
                let (handle, kb) = (self.reg(Reg::Bx), self.reg(Reg::Dx) as usize);
                let Some(i) = self.xms.find(handle) else { return self.xms_fail(BAD_HANDLE) };
                if self.xms.blocks[i].locks > 0 {
                    return self.xms_fail(LOCKED);
                }
                // only in place: growing needs the space behind the block, shrinking always works
                let old = self.xms.blocks[i];
                let behind = old.base + old.kb * 1024;
                let room = self.xms.gaps().iter().find(|g| g.0 == behind).map_or(0, |g| g.1);
                if kb <= old.kb + room {
                    self.xms.blocks[i].kb = kb;
                    self.xms_ok();
                } else {
                    self.xms_fail(NO_MEMORY);
                }
            }
            0x10 | 0x11 => self.xms_fail(0xB0), // upper memory blocks: none
            _ => self.xms_fail(NOT_IMPLEMENTED),
        }
    }

    /// Where an XMS move end points to: a handle with an offset, or (handle 0) a real mode far pointer.
    fn xms_address(&self, handle: u16, offset: u32, length: usize, source: bool) -> Result<usize, u8> {
        let bad = if source { BAD_SOURCE } else { BAD_DESTINATION };
        if handle == 0 {
            let address = ((offset >> 16) as usize) * 16 + (offset & 0xFFFF) as usize;
            return if address + length <= 0x11_0000 { Ok(address) } else { Err(bad) };
        }
        let i = self.xms.find(handle).ok_or(if source { 0xA3 } else { 0xA5 })?;
        let b = self.xms.blocks[i];
        let offset = offset as usize;
        if offset.checked_add(length).is_none_or(|end| end > b.kb * 1024) {
            return Err(if source { 0xA4 } else { 0xA6 });
        }
        Ok(b.base + offset)
    }

    fn xms_move(&mut self) {
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Si));
        let Some(raw) = self.client(segment, offset, 16).map(|r| r.to_vec()) else { return self.xms_fail(BAD_LENGTH) };
        let length = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        let source_handle = u16::from_le_bytes([raw[4], raw[5]]);
        let source_offset = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]);
        let target_handle = u16::from_le_bytes([raw[10], raw[11]]);
        let target_offset = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
        if length % 2 != 0 {
            return self.xms_fail(BAD_LENGTH);
        }
        let from = match self.xms_address(source_handle, source_offset, length, true) {
            Ok(a) => a,
            Err(code) => return self.xms_fail(code),
        };
        let to = match self.xms_address(target_handle, target_offset, length, false) {
            Ok(a) => a,
            Err(code) => return self.xms_fail(code),
        };
        self.copy_linear(from, to, length);
        self.xms_ok();
    }

    fn copy_linear(&mut self, from: usize, to: usize, length: usize) {
        if self.in_window(from, length) || self.in_window(to, length) {
            // the window of a VESA mode is somewhere else in the RAM (and at most the first 1.1 MiB reach it)
            let Some(data) = self.linear(from, length).map(|d| d.to_vec()) else { return };
            if let Some(target) = self.linear(to, length) {
                target.copy_from_slice(&data);
            }
            return;
        }
        self.window_return();
        let ram = self.machine.memory.ram();
        if from + length <= ram.len() && to + length <= ram.len() {
            ram.copy_within(from..from + length, to);
        }
    }

    /// INT 15h AH=87h: copy CX words between linear addresses given by the descriptors at ES:SI + 10h and + 18h.
    pub(super) fn move_extended(&mut self) {
        let (segment, offset, words) = (self.reg(Reg::Es), self.reg(Reg::Si), self.reg(Reg::Cx) as usize);
        let Some(table) = self.client(segment, offset, 0x30).map(|t| t.to_vec()) else {
            self.set_ah(2);
            return self.carry(true);
        };
        let base = |d: &[u8]| d[2] as usize | (d[3] as usize) << 8 | (d[4] as usize) << 16 | (d[7] as usize) << 24;
        let (from, to) = (base(&table[0x10..0x18]), base(&table[0x18..0x20]));
        let length = words * 2;
        let end = self.machine.memory.ram().len();
        if from + length > end || to + length > end {
            self.set_ah(3);
            return self.carry(true);
        }
        self.copy_linear(from, to, length);
        self.set_ah(0);
        self.carry(false);
    }
}
