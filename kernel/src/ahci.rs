//! AHCI (SATA): one command at a time, through a bounce buffer. Completions arrive as an MSI message when the
//! controller has one (the thread sleeps meanwhile), else the command is polled.

use crate::block::{self, BlockDevice, Result};
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, irq, pci, println};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};

const BOUNCE: usize = 64 * 1024;

// port registers (byte offsets)
const CLB: usize = 0x00;
const FB: usize = 0x08;
const IS: usize = 0x10;
const CMD: usize = 0x18;
const TFD: usize = 0x20;
const SIG: usize = 0x24;
const SSTS: usize = 0x28;
const SERR: usize = 0x30;
const CI: usize = 0x38;
const IE: usize = 0x14;
const PORT_EVENTS: u32 = 0x7800_0001; // D2H register FIS (a command is done) and the error interrupts

/// What the interrupt handler needs: the HBA registers and, per port, the interrupt status it has collected.
struct Hba {
    regs: Regs,
    pending: [AtomicU32; 32],
}

/// MSI handler: moves each port's interrupt status into `pending` and acknowledges it, so that the controller
/// (level triggered inside) can raise the next message.
fn interrupt(data: u64) -> crate::irq::Claim {
    let hba = unsafe { &*(data as *const Hba) };
    let status = hba.regs.read(0x08);
    if status == 0 {
        return crate::irq::Claim::NotMine;
    }
    for i in 0..32 {
        if status & (1 << i) != 0 {
            let port = Regs(hba.regs.0 + 0x100 + i * 0x80);
            let bits = port.read(IS);
            port.write(IS, bits);
            hba.pending[i].fetch_or(bits, Ordering::AcqRel);
        }
    }
    hba.regs.write(0x08, status);
    crate::task::wake(hba as *const Hba as usize); // the thread that waits on this controller
    crate::irq::Claim::Woke
}

#[derive(Clone, Copy)]
struct Regs(usize);

impl Regs {
    fn read(self, reg: usize) -> u32 {
        unsafe { ((self.0 + reg) as *const u32).read_volatile() }
    }
    fn write(self, reg: usize, value: u32) {
        unsafe { ((self.0 + reg) as *mut u32).write_volatile(value) }
    }
    fn wait_clear(self, reg: usize, mask: u32, seconds: u64) -> bool {
        let end = cpu::Deadline::after_ms(seconds * 1000);
        while self.read(reg) & mask != 0 {
            if end.expired() {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }
}

struct Port {
    regs: Regs,
    page: Dma, // +0 command list, +1024 received FIS, +2048 command table
    bounce: Dma,
    dead: bool,
    irq: Option<(&'static Hba, usize)>, // completions by interrupt
}

impl Port {
    fn command(&mut self, cmd: u8, lba: u64, count: u16, bytes: usize, write: bool) -> Result<()> {
        // After a timeout the controller may still own the buffers.
        if self.dead || !self.regs.wait_clear(TFD, 0x88, 5) {
            return Err("I/O error");
        }
        let (table, buffer) = (self.page.addr() + 2048, self.bounce.addr());
        let fis = &mut self.page.bytes()[2048..2048 + 256];
        fis.fill(0);
        let l = lba.to_le_bytes();
        let c = count.to_le_bytes();
        fis[..14].copy_from_slice(&[0x27, 0x80, cmd, 0, l[0], l[1], l[2], 0x40, l[3], l[4], l[5], 0, c[0], c[1]]);
        self.page.write32(2048 + 0x80, buffer as u32);
        self.page.write32(2048 + 0x84, (buffer >> 32) as u32);
        self.page.write32(2048 + 0x8C, bytes.saturating_sub(1) as u32);
        self.page.write32(0, 5 | (write as u32) << 6 | ((bytes != 0) as u32) << 16);
        self.page.write32(4, 0);
        self.page.write32(8, table as u32);
        self.page.write32(12, (table >> 32) as u32);

        self.regs.write(IS, u32::MAX);
        if let Some((hba, n)) = self.irq {
            hba.pending[n].store(0, Ordering::Release);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.regs.write(CI, 1);
        let regs = self.regs;
        let status = || self.irq.map_or(0, |(hba, n)| hba.pending[n].load(Ordering::Acquire));
        let key = self.irq.map_or(0, |(hba, _)| hba as *const Hba as usize);
        irq::wait_for(key, 10_000, self.irq.is_some(), || {
            regs.read(CI) & 1 == 0 || (regs.read(IS) | status()) & 0x4000_0000 != 0
        });
        if self.regs.read(CI) & 1 != 0
            || self.regs.read(TFD) & 0x21 != 0
            || (self.regs.read(IS) | status()) & 0x7800_0000 != 0
        {
            self.dead = true;
            println!("ahci: command {cmd:x} failed at LBA {lba}, drive disabled");
            return Err("I/O error");
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

struct Drive {
    port: Mutex<Port>,
    sectors: u64,
}

impl Drive {
    fn check(&self, lba: u64, len: usize) -> Result<()> {
        let count = (len / 512) as u64;
        if len % 512 != 0 || lba >= self.sectors || count > self.sectors - lba {
            return Err("access past the end of the disk");
        }
        Ok(())
    }
}

impl BlockDevice for Drive {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut port = self.port.lock();
        for chunk in buf.chunks_mut(BOUNCE) {
            port.command(0x25, lba, (chunk.len() / 512) as u16, chunk.len(), false)?;
            chunk.copy_from_slice(&port.bounce.bytes()[..chunk.len()]);
            lba += (chunk.len() / 512) as u64;
        }
        Ok(())
    }
    fn write(&self, mut lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut port = self.port.lock();
        for chunk in buf.chunks(BOUNCE) {
            port.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            port.command(0x35, lba, (chunk.len() / 512) as u16, chunk.len(), true)?;
            lba += (chunk.len() / 512) as u64;
        }
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        self.port.lock().command(0xEA, 0, 0, 0, false)
    }
}

fn port_init(regs: Regs, wide: bool, hba: Option<(&'static Hba, usize)>) {
    if regs.read(SSTS) & 0xF != 3 {
        return;
    }
    regs.write(CMD, regs.read(CMD) & !1);
    if !regs.wait_clear(CMD, 0x8000, 1) {
        return;
    }
    regs.write(CMD, regs.read(CMD) & !0x10);
    if !regs.wait_clear(CMD, 0x4000, 1) {
        return;
    }
    let (Some(page), Some(bounce)) = (Dma::new(4096), Dma::new(BOUNCE)) else { return };
    if !wide && (page.addr() + 4096 > u32::MAX as u64 || bounce.addr() + BOUNCE as u64 > u32::MAX as u64) {
        return;
    }
    regs.write(CLB, page.addr() as u32);
    regs.write(CLB + 4, (page.addr() >> 32) as u32);
    regs.write(FB, (page.addr() + 1024) as u32);
    regs.write(FB + 4, ((page.addr() + 1024) >> 32) as u32);
    regs.write(SERR, u32::MAX);
    regs.write(CMD, regs.read(CMD) | 0x10);
    regs.write(CMD, regs.read(CMD) | 1);

    // The signature is only valid once FIS receive is on and the device is ready.
    let end = cpu::Deadline::after_ms(1000);
    while (regs.read(SIG) == u32::MAX || regs.read(TFD) & 0x80 != 0) && !end.expired() {
        core::hint::spin_loop();
    }
    let mut port = Port { regs, page, bounce, dead: false, irq: hba };
    let usable = regs.read(SIG) == 0x101 && port.command(0xEC, 0, 0, 512, false).is_ok();
    let mut sectors = 0;
    if usable {
        let id = port.bounce.bytes();
        let word = |n: usize| u16::from_le_bytes([id[2 * n], id[2 * n + 1]]);
        if word(106) & 0xD000 == 0x5000 {
            println!("ahci: drive without 512 byte sectors ignored");
        } else if word(83) & 0x400 != 0 {
            sectors = u64::from_le_bytes(id[200..208].try_into().unwrap());
        }
    }
    if sectors == 0 {
        regs.write(CMD, regs.read(CMD) & !0x11);
        if !regs.wait_clear(CMD, 0xC000, 1) {
            core::mem::forget(port); // the controller may still write into it
        }
        return;
    }
    if hba.is_some() {
        regs.write(IS, u32::MAX);
        regs.write(IE, PORT_EVENTS);
    }
    block::register(Arc::new(Drive { port: Mutex::new(port), sectors }));
}

pub fn init() {
    let mut controllers = alloc::vec::Vec::new();
    pci::for_each(|f| {
        if f.class() == 0x010601 {
            controllers.push(f);
        }
    });
    for f in controllers {
        let bar = f.read(0x24) & !0xF;
        if bar == 0 {
            continue;
        }
        f.write(4, f.read(4) & 0xFFFF | 6); // memory space, bus master
        let hba = Regs(bar as usize);
        hba.write(4, hba.read(4) | 0x8000_0000); // AHCI enable
        if hba.read(0x24) & 1 != 0 {
            hba.write(0x28, hba.read(0x28) | 2); // take over from firmware
            hba.wait_clear(0x28, 1, 2);
        }
        let (implemented, wide) = (hba.read(0x0C), hba.read(0) >> 31 != 0);
        // one MSI message for the whole controller; the structure stays for good (the controller keeps its pointers)
        let shared: &'static Hba = alloc::boxed::Box::leak(alloc::boxed::Box::new(Hba {
            regs: hba,
            pending: [const { AtomicU32::new(0) }; 32],
        }));
        let message = f.message_interrupt("ahci", interrupt, shared as *const Hba as u64).is_some();
        for i in 0..32 {
            if implemented & (1 << i) != 0 {
                port_init(Regs(bar as usize + 0x100 + i * 0x80), wide, message.then_some((shared, i)));
            }
        }
        if message {
            hba.write(0x08, u32::MAX);
            hba.write(4, hba.read(4) | 2); // global interrupt enable
        }
    }
}
