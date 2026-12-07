//! NVMe: one admin and one I/O queue pair per controller, polled, one command at
//! a time, through a bounce buffer. 512-byte and 4 KiB namespaces.

use crate::block::{self, BlockDevice, Result};
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, irq, pci, println};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

const DEPTH: usize = 32;
const BOUNCE: usize = 64 * 1024;

struct Queue {
    submit: Dma,
    complete: Dma,
    tail: usize,
    head: usize,
    phase: u16,
    id: usize,
}

impl Queue {
    fn new(id: usize) -> Option<Queue> {
        Some(Queue { submit: Dma::new(4096)?, complete: Dma::new(4096)?, tail: 0, head: 0, phase: 1, id })
    }
}

struct Controller {
    base: usize,
    stride: usize,
    admin: Queue,
    io: Queue,
    bounce: Dma,
    prp_list: Dma,
    max_bytes: usize,
    dead: bool,
    msi: bool, // completions raise an interrupt (vector 0), threads sleep instead of spinning
}

#[derive(Default)]
struct Command {
    opcode: u8,
    nsid: u32,
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
}

impl Controller {
    fn read32(&self, reg: usize) -> u32 {
        unsafe { ((self.base + reg) as *const u32).read_volatile() }
    }
    fn write32(&self, reg: usize, value: u32) {
        unsafe { ((self.base + reg) as *mut u32).write_volatile(value) }
    }
    fn write64(&self, reg: usize, value: u64) {
        self.write32(reg, value as u32);
        self.write32(reg + 4, (value >> 32) as u32);
    }

    fn wait_ready(&self, ready: u32, ms: u64) -> bool {
        let end = cpu::Deadline::after_ms(ms);
        while self.read32(0x1C) & 1 != ready {
            if end.expired() || self.read32(0x1C) & 2 != 0 {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }

    fn submit(&mut self, admin: bool, c: Command) -> Result<()> {
        if self.dead {
            return Err("I/O error");
        }
        let (base, stride, msi) = (self.base, self.stride, self.msi);
        let q = if admin { &mut self.admin } else { &mut self.io };
        let at = q.tail * 64;
        q.submit.bytes()[at..at + 64].fill(0);
        let words = [
            (0, c.opcode as u32 | (q.tail as u32) << 16),
            (1, c.nsid),
            (6, c.prp1 as u32),
            (7, (c.prp1 >> 32) as u32),
            (8, c.prp2 as u32),
            (9, (c.prp2 >> 32) as u32),
            (10, c.cdw10),
            (11, c.cdw11),
            (12, c.cdw12),
        ];
        for (i, w) in words {
            q.submit.write32(at + i * 4, w);
        }
        q.tail = (q.tail + 1) % DEPTH;
        fence(Ordering::SeqCst);
        let doorbell = |index: usize, value: usize| unsafe {
            ((base + 0x1000 + index * stride) as *mut u32).write_volatile(value as u32)
        };
        doorbell(2 * q.id, q.tail);

        let entry = (q.complete.addr() as usize + q.head * 16 + 14) as *const u16;
        let phase = q.phase;
        let mut status = 0u16;
        let arrived = irq::wait_for(base, 10_000, msi, || {
            status = unsafe { entry.read_volatile() };
            status & 1 == phase
        });
        if !arrived {
            self.dead = true;
            println!("nvme: command timed out, controller disabled");
            return Err("I/O error");
        }
        let status = status >> 1;
        q.head = (q.head + 1) % DEPTH;
        if q.head == 0 {
            q.phase ^= 1;
        }
        doorbell(2 * q.id + 1, q.head);
        fence(Ordering::SeqCst);
        if status != 0 { Err("I/O error") } else { Ok(()) }
    }

    /// PRP entries for the first `len` bytes of the bounce buffer.
    fn prps(&mut self, len: usize) -> (u64, u64) {
        let start = self.bounce.addr();
        if len <= 4096 {
            (start, 0)
        } else if len <= 8192 {
            (start, start + 4096)
        } else {
            for i in 1..len.div_ceil(4096) {
                let page = start + i as u64 * 4096;
                self.prp_list.write32((i - 1) * 8, page as u32);
                self.prp_list.write32((i - 1) * 8 + 4, (page >> 32) as u32);
            }
            (start, self.prp_list.addr())
        }
    }

    fn identify(&mut self, cns: u32, nsid: u32) -> Result<()> {
        let prp1 = self.bounce.addr();
        self.submit(true, Command { opcode: 6, nsid, prp1, cdw10: cns, ..Default::default() })
    }
}

struct Namespace {
    controller: Arc<Mutex<Controller>>,
    nsid: u32,
    sector: usize,
    sectors: u64,
}

impl Namespace {
    fn transfer(&self, c: &mut Controller, opcode: u8, lba: u64, len: usize) -> Result<()> {
        let (prp1, prp2) = c.prps(len);
        c.submit(
            false,
            Command {
                opcode,
                nsid: self.nsid,
                prp1,
                prp2,
                cdw10: lba as u32,
                cdw11: (lba >> 32) as u32,
                cdw12: (len / self.sector - 1) as u32,
            },
        )
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        if len % self.sector != 0 || lba >= self.sectors || (len / self.sector) as u64 > self.sectors - lba {
            return Err("access past the end of the disk");
        }
        Ok(())
    }
}

impl BlockDevice for Namespace {
    fn sector_size(&self) -> usize {
        self.sector
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut c = self.controller.lock();
        let max = c.max_bytes;
        for chunk in buf.chunks_mut(max) {
            self.transfer(&mut c, 2, lba, chunk.len())?;
            chunk.copy_from_slice(&c.bounce.bytes()[..chunk.len()]);
            lba += (chunk.len() / self.sector) as u64;
        }
        Ok(())
    }
    fn write(&self, mut lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut c = self.controller.lock();
        let max = c.max_bytes;
        for chunk in buf.chunks(max) {
            c.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            self.transfer(&mut c, 1, lba, chunk.len())?;
            lba += (chunk.len() / self.sector) as u64;
        }
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        self.controller.lock().submit(false, Command { opcode: 0, nsid: self.nsid, ..Default::default() })
    }
}

fn start(function: pci::Function, base: usize) -> Option<()> {
    let (admin, io) = (Queue::new(0)?, Queue::new(1)?);
    let mut c = Controller {
        base,
        stride: 4,
        admin,
        io,
        bounce: Dma::new(BOUNCE)?,
        prp_list: Dma::new(4096)?,
        max_bytes: BOUNCE,
        dead: false,
        msi: false,
    };
    let (cap_low, cap_high) = (c.read32(0), c.read32(4));
    c.stride = 4 << (cap_high & 0xF);
    let timeout = ((cap_low >> 24) as u64 + 1) * 500;
    if cap_high >> 16 & 0xF != 0 || (cap_low & 0xFFFF) + 1 < DEPTH as u32 {
        return None; // needs pages above 4 KiB or very short queues
    }
    c.write32(0x14, c.read32(0x14) & !1);
    if !c.wait_ready(0, timeout) {
        return None;
    }
    c.write32(0x24, ((DEPTH - 1) << 16 | (DEPTH - 1)) as u32);
    c.write64(0x28, c.admin.submit.addr());
    c.write64(0x30, c.admin.complete.addr());
    // completions as MSI-X or MSI messages when the device has them (vector 0 for both queues)
    c.msi = function.message_interrupt(irq::wake_key, base as u64).is_some();
    c.write32(0x14, 4 << 20 | 6 << 16 | 1);
    if !c.wait_ready(1, timeout) {
        core::mem::forget(c);
        return None;
    }
    if c.identify(1, 0).is_err() {
        core::mem::forget(c);
        return None;
    }
    let id = c.bounce.bytes();
    let (mdts, count) = (id[77], u32::from_le_bytes(id[516..520].try_into().unwrap()));
    if mdts > 0 && mdts < 16 {
        c.max_bytes = BOUNCE.min(4096 << mdts);
    }
    let (cq, sq, size) = (c.io.complete.addr(), c.io.submit.addr(), ((DEPTH - 1) << 16 | 1) as u32);
    let created = c
        .submit(
            true,
            Command { opcode: 5, prp1: cq, cdw10: size, cdw11: 1 | (c.msi as u32) << 1, ..Default::default() },
        )
        .and_then(|()| {
            c.submit(true, Command { opcode: 1, prp1: sq, cdw10: size, cdw11: 1 << 16 | 1, ..Default::default() })
        });
    if created.is_err() {
        core::mem::forget(c); // the controller still knows the admin queues
        return None;
    }

    let mut found = Vec::new();
    for nsid in 1..=count.min(16) {
        if c.identify(0, nsid).is_err() {
            continue;
        }
        let data = c.bounce.bytes();
        let sectors = u64::from_le_bytes(data[..8].try_into().unwrap());
        let format = 128 + (data[26] & 0xF) as usize * 4;
        let (metadata, shift) = (u16::from_le_bytes([data[format], data[format + 1]]), data[format + 2]);
        if sectors == 0 {
            continue;
        }
        if metadata != 0 || (shift != 9 && shift != 12) {
            println!("nvme: namespace {nsid} has an unsupported block format");
            continue;
        }
        found.push((nsid, 1usize << shift, sectors));
    }
    let controller = Arc::new(Mutex::new(c));
    // The controller stays enabled, so its queues must never be freed.
    core::mem::forget(controller.clone());
    for (nsid, sector, sectors) in found {
        block::register(Arc::new(Namespace { controller: controller.clone(), nsid, sector, sectors }));
    }
    Some(())
}

pub fn init() {
    let mut controllers = Vec::new();
    pci::for_each(|f| {
        if f.class() == 0x010802 {
            controllers.push(f);
        }
    });
    for f in controllers {
        let base = (f.read(0x14) as u64) << 32 | (f.read(0x10) & !0xF) as u64;
        if base == 0 {
            continue;
        }
        f.write(4, f.read(4) & 0xFFFF | 6);
        if start(f, base as usize).is_none() {
            println!("nvme: controller could not be started");
        }
    }
}
