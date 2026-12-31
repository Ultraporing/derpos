//! NVMe: one admin and one I/O queue pair per controller. 512-byte and 4 KiB namespaces.
//!
//! Reads and writes go straight between the device and the caller's buffer when that is heap memory (physically
//! contiguous) and dword aligned: one command per `max_bytes` (the controller's MDTS, at most 1 MiB), up to `BATCH` of
//! them in flight behind one doorbell. Other buffers go through a bounce buffer, one command at a time.

mod queue;

use crate::block::{self, BlockDevice, Result};
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, irq, pci, phys, println};
use alloc::sync::Arc;
use alloc::vec::Vec;
use queue::{BATCH, Command, DEPTH, Doorbells, Queue};

const BOUNCE: usize = 64 * 1024;
/// The most one command moves: 256 pages, so its PRP list fits one page even when the buffer starts mid-page.
const MAX_DIRECT: usize = 1 << 20;

struct Controller {
    bells: Doorbells,
    admin: Queue,
    io: Queue,
    bounce: Dma,
    prp_lists: Dma, // one page per command of a batch
    max_bytes: usize,
    dead: bool,
}

impl Controller {
    fn read32(&self, reg: usize) -> u32 {
        unsafe { ((self.bells.base + reg) as *const u32).read_volatile() }
    }
    fn write32(&self, reg: usize, value: u32) {
        unsafe { ((self.bells.base + reg) as *mut u32).write_volatile(value) }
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

    fn admin(&mut self, c: Command) -> Result<()> {
        queue::run(&mut self.admin, self.bells, &mut self.dead, &[c])
    }

    fn identify(&mut self, cns: u32, nsid: u32) -> Result<()> {
        let prp1 = self.bounce.phys();
        self.admin(Command { opcode: 6, nsid, prp1, cdw10: cns, ..Default::default() })
    }
}

struct Namespace {
    controller: Arc<Mutex<Controller>>,
    nsid: u32,
    sector: usize,
    sectors: u64,
}

impl Namespace {
    fn command(&self, opcode: u8, lba: u64, len: usize, (prp1, prp2): (u64, u64)) -> Command {
        Command {
            opcode,
            nsid: self.nsid,
            prp1,
            prp2,
            cdw10: lba as u32,
            cdw11: (lba >> 32) as u32,
            cdw12: (len / self.sector - 1) as u32,
            ..Default::default()
        }
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        if len % self.sector != 0 || lba >= self.sectors || (len / self.sector) as u64 > self.sectors - lba {
            return Err("access past the end of the disk");
        }
        Ok(())
    }

    /// Moves `len` bytes between the disk and `start` (heap memory, dword aligned), several commands at once.
    fn direct(&self, c: &mut Controller, opcode: u8, mut lba: u64, start: u64, len: usize) -> Result<()> {
        let max = c.max_bytes;
        let mut done = 0;
        while done < len {
            let mut batch = [Command::default(); BATCH];
            let mut n = 0;
            while n < BATCH && done < len {
                let size = max.min(len - done);
                let list = &mut c.prp_lists.bytes()[n * 4096..(n + 1) * 4096];
                batch[n] = self.command(opcode, lba, size, queue::prps(start + done as u64, size, list));
                lba += (size / self.sector) as u64;
                done += size;
                n += 1;
            }
            queue::run(&mut c.io, c.bells, &mut c.dead, &batch[..n])?;
        }
        Ok(())
    }

    /// One bounce buffer full at a time, for memory a device cannot reach by its address.
    fn bounced(&self, c: &mut Controller, opcode: u8, lba: u64, len: usize) -> Result<()> {
        let list = &mut c.prp_lists.bytes()[..4096];
        let command = self.command(opcode, lba, len, queue::prps(c.bounce.phys(), len, list));
        queue::run(&mut c.io, c.bells, &mut c.dead, &[command])
    }

    fn read_bounced(&self, c: &mut Controller, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        let step = c.max_bytes.min(BOUNCE);
        for chunk in buf.chunks_mut(step) {
            self.bounced(c, 2, lba, chunk.len())?;
            chunk.copy_from_slice(&c.bounce.bytes()[..chunk.len()]);
            lba += (chunk.len() / self.sector) as u64;
        }
        Ok(())
    }
}

/// Can the device move data straight to and from this buffer?
fn reachable(buf: &[u8]) -> bool {
    buf.as_ptr() as usize % 4 == 0 && crate::mem::is_heap(buf.as_ptr() as u64, buf.len())
}

impl BlockDevice for Namespace {
    fn sector_size(&self) -> usize {
        self.sector
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut guard = self.controller.lock();
        let c = &mut *guard;
        if reachable(buf) {
            return self.direct(c, 2, lba, phys::of(buf.as_ptr()), buf.len());
        }
        self.read_bounced(c, lba, buf)
    }
    /// The commands of all requests go out `BATCH` at a time behind one doorbell, whichever request they belong to;
    /// a command that fails fails only its own request.
    fn read_many(&self, requests: &mut [block::Request<'_>]) {
        let mut guard = self.controller.lock();
        let c = &mut *guard;
        let max = c.max_bytes;
        let mut pieces = Vec::new(); // (request, lba, address, bytes): one command each
        for (i, r) in requests.iter_mut().enumerate() {
            r.result = self.check(r.lba, r.buf.len());
            if r.result.is_err() {
                continue;
            }
            if !reachable(r.buf) {
                r.result = self.read_bounced(c, r.lba, r.buf);
                continue;
            }
            let (start, len) = (phys::of(r.buf.as_ptr()), r.buf.len());
            for done in (0..len).step_by(max) {
                pieces.push((i, r.lba + (done / self.sector) as u64, start + done as u64, max.min(len - done)));
            }
        }
        for group in pieces.chunks(BATCH) {
            let mut batch = [Command::default(); BATCH];
            for (n, &(_, lba, start, len)) in group.iter().enumerate() {
                let list = &mut c.prp_lists.bytes()[n * 4096..(n + 1) * 4096];
                batch[n] = self.command(2, lba, len, queue::prps(start, len, list));
            }
            let failed = queue::run_each(&mut c.io, c.bells, &mut c.dead, &batch[..group.len()]);
            for (n, &(i, ..)) in group.iter().enumerate() {
                match failed {
                    Err(e) => requests[i].result = Err(e),
                    Ok(mask) if mask & 1 << n != 0 => requests[i].result = Err("I/O error"),
                    Ok(_) => {}
                }
            }
        }
    }
    fn write(&self, mut lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut guard = self.controller.lock();
        let c = &mut *guard;
        if reachable(buf) {
            return self.direct(c, 1, lba, phys::of(buf.as_ptr()), buf.len());
        }
        let step = c.max_bytes.min(BOUNCE);
        for chunk in buf.chunks(step) {
            c.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            self.bounced(c, 1, lba, chunk.len())?;
            lba += (chunk.len() / self.sector) as u64;
        }
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        let mut guard = self.controller.lock();
        let c = &mut *guard;
        let flush = Command { opcode: 0, nsid: self.nsid, ..Default::default() };
        queue::run(&mut c.io, c.bells, &mut c.dead, &[flush])
    }
}

fn start(function: pci::Function, base: usize) -> Option<()> {
    let (admin, io) = (Queue::new(0)?, Queue::new(1)?);
    let mut c = Controller {
        bells: Doorbells { base, stride: 4, msi: false, function },
        admin,
        io,
        bounce: Dma::new(BOUNCE)?,
        prp_lists: Dma::new(BATCH * 4096)?,
        max_bytes: BOUNCE,
        dead: false,
    };
    let (cap_low, cap_high) = (c.read32(0), c.read32(4));
    c.bells.stride = 4 << (cap_high & 0xF);
    let timeout = ((cap_low >> 24) as u64 + 1) * 500;
    if cap_high >> 16 & 0xF != 0 || (cap_low & 0xFFFF) + 1 < DEPTH as u32 {
        return None; // needs pages above 4 KiB or very short queues
    }
    c.write32(0x14, c.read32(0x14) & !1);
    if !c.wait_ready(0, timeout) {
        return None;
    }
    c.write32(0x24, ((DEPTH - 1) << 16 | (DEPTH - 1)) as u32);
    c.write64(0x28, c.admin.submit_addr());
    c.write64(0x30, c.admin.complete_addr());
    // completions as MSI-X or MSI messages when the device has them (vector 0 for both queues)
    c.bells.msi = function.message_interrupt("nvme", irq::wake_key, base as u64).is_some();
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
    // MDTS is a power of two of the minimum page size (4 KiB here); 0 means no limit
    c.max_bytes = if mdts == 0 || mdts >= 8 { MAX_DIRECT } else { 4096 << mdts };
    let (cq, sq, size) = (c.io.complete_addr(), c.io.submit_addr(), ((DEPTH - 1) << 16 | 1) as u32);
    let msi = c.bells.msi as u32;
    let created = c
        .admin(Command { opcode: 5, prp1: cq, cdw10: size, cdw11: 1 | msi << 1, ..Default::default() })
        .and_then(|()| c.admin(Command { opcode: 1, prp1: sq, cdw10: size, cdw11: 1 << 16 | 1, ..Default::default() }));
    if created.is_err() {
        core::mem::forget(c); // the controller may still know the admin queues
        return None;
    }

    let mut found = Vec::new();
    for nsid in 1..=count.min(16) {
        if c.identify(0, nsid).is_err() {
            continue;
        }
        let data = c.bounce.bytes();
        let sectors = block::believable(u64::from_le_bytes(data[..8].try_into().unwrap()));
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
        if start(f, phys::phys_to_virt(base) as usize).is_none() {
            println!("nvme: controller could not be started");
        }
    }
}
