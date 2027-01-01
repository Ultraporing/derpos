//! One AHCI port: commands in several command slots at once, behind one write of the command issue register.
//! Reads use native command queueing (READ FPDMA QUEUED, a tag per slot) when the controller and the drive have it;
//! otherwise, and for writes, the slots hold ordinary DMA commands that the controller runs one after the other.
//! The device moves the data straight to and from the caller's buffer when it is heap memory (physically contiguous) that
//! the controller can address; other buffers go through the bounce buffer.
//! A command that fails or does not finish resets the port and is tried again (`recover.rs`).

use super::{Hba, Regs};
use crate::block::Result;
use crate::dma::Dma;
use crate::{irq, pci};
use core::sync::atomic::{Ordering, fence};

pub const BOUNCE: usize = 64 * 1024;
/// Command slots used at once: each has a 256-byte command table in the port's page.
pub const SLOTS: usize = 8;
/// The most one command moves (one PRDT entry, which may hold up to 4 MiB).
pub const MAX_BYTES: usize = 1 << 20;

// port registers (byte offsets)
pub const CLB: usize = 0x00;
pub const FB: usize = 0x08;
pub const IS: usize = 0x10;
pub const IE: usize = 0x14;
pub const CMD: usize = 0x18;
pub const TFD: usize = 0x20;
pub const SIG: usize = 0x24;
pub const SSTS: usize = 0x28;
pub const SERR: usize = 0x30;
pub const SCTL: usize = 0x2C;
const SACT: usize = 0x34;
const CI: usize = 0x38;
/// Interface, host bus data and fatal, task file errors.
const ERRORS: u32 = 0x7800_0000;

pub const READ_DMA_EXT: u8 = 0x25;
pub const WRITE_DMA_EXT: u8 = 0x35;
const READ_FPDMA_QUEUED: u8 = 0x60;
pub const FLUSH_CACHE_EXT: u8 = 0xEA;

/// How one attempt at some commands ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// the controller or the drive reported an error
    Error,
    /// no answer in time
    Timeout,
}

/// How long the drive may take, as Linux allows: a busy drive (or the host of a virtual one) stalls for longer
/// than a few seconds, above all while it empties its write cache.
const TIMEOUT_MS: u64 = 30_000;
const FLUSH_TIMEOUT_MS: u64 = 60_000;
pub const IDENTIFY: u8 = 0xEC;

/// One command: `bytes` at the address `buffer` (0 bytes: no data).
#[derive(Clone, Copy, Default)]
pub struct Command {
    pub command: u8,
    pub lba: u64,
    pub sectors: u32,
    pub buffer: u64,
    pub bytes: usize,
}

pub struct Port {
    pub regs: Regs,
    pub page: Dma, // +0 command list, +1024 received FIS, +2048 command tables (SLOTS x 256 bytes)
    pub bounce: Dma,
    pub dead: bool,
    pub irq: Option<(&'static Hba, usize)>, // completions by interrupt
    pub function: pci::Function,
    /// 64-bit addresses (CAP.S64A); otherwise every buffer must lie below 4 GiB.
    pub wide: bool,
    /// command slots this port uses (at most `SLOTS`)
    pub slots: usize,
    /// reads go out as queued commands
    pub ncq: bool,
    /// serial number and sector count, checked again after a port reset (a port may hold another drive by then)
    pub identity: Option<([u8; 20], u64)>,
    /// where IDENTIFY writes during that check (the bounce buffer may hold the data of the command in hand)
    pub ident: Dma,
    /// timeouts in a row; too many and the drive is given up
    pub strikes: u32,
    /// written since the last successful flush
    pub dirty: bool,
    /// see `BlockDevice::losses`
    pub losses: u64,
}

impl Port {
    /// Can the controller move data straight to and from this buffer?
    pub fn reachable(&self, address: u64, len: usize) -> bool {
        address % 2 == 0
            && crate::mem::is_heap(address, len)
            && (self.wide
                || crate::phys::virt_to_phys(address).checked_add(len as u64).is_some_and(|end| end <= 1 << 32))
    }

    fn prepare(&mut self, slot: usize, c: &Command, write: bool, queued: bool) {
        let table = self.page.phys() + 2048 + slot as u64 * 256;
        let at = 2048 + slot * 256;
        let fis = &mut self.page.bytes()[at..at + 256];
        fis.fill(0);
        let l = c.lba.to_le_bytes();
        let n = (c.sectors as u16).to_le_bytes(); // 65536 sectors are written as 0
        let header = if queued {
            // the sector count goes into the features field, the tag into the count field
            [0x27, 0x80, READ_FPDMA_QUEUED, n[0], l[0], l[1], l[2], 0x40, l[3], l[4], l[5], n[1], (slot as u8) << 3, 0]
        } else {
            [0x27, 0x80, c.command, 0, l[0], l[1], l[2], 0x40, l[3], l[4], l[5], 0, n[0], n[1]]
        };
        fis[..14].copy_from_slice(&header);
        self.page.write32(at + 0x80, c.buffer as u32);
        self.page.write32(at + 0x84, (c.buffer >> 32) as u32);
        self.page.write32(at + 0x8C, c.bytes.saturating_sub(1) as u32);
        let entry = slot * 32;
        self.page.write32(entry, 5 | (write as u32) << 6 | ((c.bytes != 0) as u32) << 16);
        self.page.write32(entry + 4, 0);
        self.page.write32(entry + 8, table as u32);
        self.page.write32(entry + 12, (table >> 32) as u32);
    }

    /// Issues up to `slots` commands and waits for all of them. Anything but `Done` leaves the port to be reset
    /// before its callers' buffers are let go.
    pub fn attempt(&mut self, commands: &[Command], write: bool, queued: bool) -> Outcome {
        if !self.regs.wait_clear(TFD, 0x88, 5) {
            return Outcome::Timeout;
        }
        let mut mask = 0u32;
        for (slot, c) in commands.iter().enumerate() {
            self.prepare(slot, c, write, queued);
            mask |= 1 << slot;
        }
        self.regs.write(IS, u32::MAX);
        if let Some((hba, n)) = self.irq {
            hba.pending[n].store(0, Ordering::Release);
        }
        fence(Ordering::SeqCst);
        if queued {
            self.regs.write(SACT, mask);
        }
        self.regs.write(CI, mask);
        let regs = self.regs;
        let msi = self.irq;
        let status = || msi.map_or(0, |(hba, n)| hba.pending[n].load(Ordering::Acquire));
        let key = msi.map_or(0, |(hba, _)| hba as *const Hba as usize);
        let flush = commands.iter().any(|c| c.command == FLUSH_CACHE_EXT);
        let arrived = irq::wait_for(key, if flush { FLUSH_TIMEOUT_MS } else { TIMEOUT_MS }, msi.is_some(), || {
            (regs.read(CI) | regs.read(SACT)) & mask == 0 || (regs.read(IS) | status()) & ERRORS != 0
        });
        let left = (regs.read(CI) | regs.read(SACT)) & mask;
        if left != 0 || regs.read(TFD) & 0x21 != 0 || (regs.read(IS) | status()) & ERRORS != 0 {
            return if arrived { Outcome::Error } else { Outcome::Timeout };
        }
        fence(Ordering::SeqCst);
        Outcome::Done
    }

    /// Runs up to `slots` commands at once. The answer has bit `i` set for each `commands[i]` that did not complete,
    /// after the port was reset and the commands tried again. Err when the drive is given up.
    pub fn run(&mut self, commands: &[Command], write: bool) -> Result<u32> {
        if self.dead {
            return Err("I/O error");
        }
        assert!(commands.len() <= self.slots);
        let queued = self.ncq && !write && commands.iter().all(|c| c.command == READ_DMA_EXT);
        let flush = commands.iter().any(|c| c.command == FLUSH_CACHE_EXT);
        self.dirty |= write;
        let first = self.attempt(commands, write, queued);
        if first == Outcome::Done {
            self.strikes = 0;
            self.dirty &= !flush;
            return Ok(0);
        }
        self.recover(first, commands[0]);
        // Which of them failed is not told reliably: each one again, on its own (they may be repeated).
        let mut failed = 0u32;
        for (i, c) in commands.iter().enumerate() {
            // A flush the drive refused is not repeated: the data it could not write is gone, and the next flush
            // would succeed without it. Nor is one that met a reset while writes were in the cache.
            let refused = c.command == FLUSH_CACHE_EXT && (first == Outcome::Error || self.dirty);
            if refused || !self.retry(*c, write) {
                failed |= 1 << i;
            }
        }
        if failed != 0 && (write || flush) {
            self.lose();
        } else if flush {
            self.dirty = false;
        }
        Ok(failed)
    }

    /// Acknowledged writes may be gone.
    pub fn lose(&mut self) {
        self.losses += 1;
        self.dirty = false;
    }

    /// One command, Err if it failed.
    pub fn one(&mut self, command: Command, write: bool) -> Result<()> {
        match self.run(&[command], write)? {
            0 => Ok(()),
            _ => Err("I/O error"),
        }
    }
}
