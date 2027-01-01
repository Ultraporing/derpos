//! AHCI (SATA). Several commands go out at once (`port.rs`): the pieces of a large request, or the requests of a
//! batch (`read_many`), with native command queueing for reads where the drive has it. Completions arrive as an MSI
//! message when the controller has one (the thread sleeps meanwhile), else the commands are polled.

mod port;
mod recover;

use crate::block::{self, BlockDevice, Request, Result};
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, phys, println};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use port::*;

/// D2H register FIS (a command is done), Set Device Bits FIS (a queued command is done) and the error interrupts.
const PORT_EVENTS: u32 = 0x7800_0009;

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

struct Drive {
    port: Mutex<Port>,
    sectors: u64,
}

/// A piece of a request that one command moves: (request, lba, address, bytes).
type Piece = (usize, u64, u64, usize);

/// Cuts `len` bytes at `address` (sector `lba`) into commands of at most `MAX_BYTES`.
fn pieces(out: &mut Vec<Piece>, request: usize, lba: u64, address: u64, len: usize) {
    for done in (0..len).step_by(MAX_BYTES) {
        out.push((request, lba + (done / 512) as u64, address + done as u64, MAX_BYTES.min(len - done)));
    }
}

impl Drive {
    fn check(&self, lba: u64, len: usize) -> Result<()> {
        let count = (len / 512) as u64;
        if len % 512 != 0 || lba >= self.sectors || count > self.sectors - lba {
            return Err("access past the end of the disk");
        }
        Ok(())
    }

    /// Runs the pieces, as many at once as the port has slots; `failed` hears of every request with a piece that
    /// did not work.
    fn run(port: &mut Port, command: u8, list: &[Piece], write: bool, mut failed: impl FnMut(usize, &'static str)) {
        for group in list.chunks(port.slots) {
            let mut commands = [Command::default(); SLOTS];
            for (n, &(_, lba, buffer, bytes)) in group.iter().enumerate() {
                commands[n] = Command { command, lba, sectors: (bytes / 512) as u32, buffer, bytes };
            }
            match port.run(&commands[..group.len()], write) {
                Err(e) => group.iter().for_each(|p| failed(p.0, e)),
                Ok(mask) => group
                    .iter()
                    .enumerate()
                    .filter(|(n, _)| mask & 1 << n != 0)
                    .for_each(|(_, p)| failed(p.0, "I/O error")),
            }
        }
    }

    /// Straight into `buf` if the controller can reach it, else through the bounce buffer.
    fn read_into(&self, port: &mut Port, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        let address = buf.as_mut_ptr() as u64;
        if port.reachable(address, buf.len()) {
            let mut list = Vec::new();
            pieces(&mut list, 0, lba, phys::virt_to_phys(address), buf.len());
            let mut result = Ok(());
            Self::run(port, READ_DMA_EXT, &list, false, |_, e| result = Err(e));
            return result;
        }
        let bounce = port.bounce.phys();
        for chunk in buf.chunks_mut(BOUNCE) {
            let (sectors, bytes) = ((chunk.len() / 512) as u32, chunk.len());
            port.one(Command { command: READ_DMA_EXT, lba, sectors, buffer: bounce, bytes }, false)?;
            chunk.copy_from_slice(&port.bounce.bytes()[..chunk.len()]);
            lba += sectors as u64;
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
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        self.read_into(&mut self.port.lock(), lba, buf)
    }
    /// The commands of all requests go out together (queued, where the drive has it); a command that still fails after
    /// a port reset and retries fails only its own request.
    fn read_many(&self, requests: &mut [Request<'_>]) {
        let mut port = self.port.lock();
        let mut list = Vec::new();
        for (i, r) in requests.iter_mut().enumerate() {
            r.result = self.check(r.lba, r.buf.len());
            if r.result.is_err() {
                continue;
            }
            let address = r.buf.as_mut_ptr() as u64;
            if port.reachable(address, r.buf.len()) {
                pieces(&mut list, i, r.lba, phys::virt_to_phys(address), r.buf.len());
            } else {
                r.result = self.read_into(&mut port, r.lba, r.buf);
            }
        }
        Self::run(&mut port, READ_DMA_EXT, &list, false, |i, e| requests[i].result = Err(e));
    }
    fn write(&self, mut lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut port = self.port.lock();
        let address = buf.as_ptr() as u64;
        if port.reachable(address, buf.len()) {
            let mut list = Vec::new();
            pieces(&mut list, 0, lba, phys::virt_to_phys(address), buf.len());
            let mut result = Ok(());
            Self::run(&mut port, WRITE_DMA_EXT, &list, true, |_, e| result = Err(e));
            return result;
        }
        let bounce = port.bounce.phys();
        for chunk in buf.chunks(BOUNCE) {
            port.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            let (sectors, bytes) = ((chunk.len() / 512) as u32, chunk.len());
            port.one(Command { command: WRITE_DMA_EXT, lba, sectors, buffer: bounce, bytes }, true)?;
            lba += sectors as u64;
        }
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        self.port.lock().one(Command { command: FLUSH_CACHE_EXT, ..Default::default() }, false)
    }
    fn losses(&self) -> u64 {
        self.port.lock().losses
    }
}

fn port_init(regs: Regs, cap: u32, function: pci::Function, hba: Option<(&'static Hba, usize)>) {
    let wide = cap >> 31 != 0;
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
    let (Some(page), Some(bounce), Some(ident)) = (Dma::new(4096), Dma::new(BOUNCE), Dma::new(512)) else { return };
    let above = |dma: &Dma, len: usize| dma.phys() + len as u64 > u32::MAX as u64;
    if !wide && (above(&page, 4096) || above(&bounce, BOUNCE) || above(&ident, 512)) {
        return;
    }
    regs.write(CLB, page.phys() as u32);
    regs.write(CLB + 4, (page.phys() >> 32) as u32);
    regs.write(FB, (page.phys() + 1024) as u32);
    regs.write(FB + 4, ((page.phys() + 1024) >> 32) as u32);
    regs.write(SERR, u32::MAX);
    regs.write(CMD, regs.read(CMD) | 0x10);
    regs.write(CMD, regs.read(CMD) | 1);

    // The signature is only valid once FIS receive is on and the device is ready.
    let end = cpu::Deadline::after_ms(1000);
    while (regs.read(SIG) == u32::MAX || regs.read(TFD) & 0x80 != 0) && !end.expired() {
        core::hint::spin_loop();
    }
    let mut port = Port {
        regs,
        page,
        bounce,
        dead: false,
        irq: hba,
        function,
        wide,
        slots: 1,
        ncq: false,
        identity: None,
        ident,
        strikes: 0,
        dirty: false,
        losses: 0,
    };
    let identify = Command { command: IDENTIFY, buffer: port.bounce.phys(), bytes: 512, ..Default::default() };
    let usable = regs.read(SIG) == 0x101 && port.one(identify, false).is_ok();
    let mut sectors = 0;
    if usable {
        let id = port.bounce.bytes();
        let word = |n: usize| u16::from_le_bytes([id[2 * n], id[2 * n + 1]]);
        if word(106) & 0xD000 == 0x5000 {
            println!("ahci: drive without 512 byte sectors ignored");
        } else if word(83) & 0x400 != 0 {
            sectors = u64::from_le_bytes(id[200..208].try_into().unwrap());
        }
        // command slots of the controller (CAP.NCS); queueing needs CAP.SNCQ and the drive's word 76 bit 8
        let slots = ((cap >> 8 & 0x1F) + 1) as usize;
        port.ncq = cap & 1 << 30 != 0 && word(76) & 1 << 8 != 0;
        let depth = if port.ncq { (word(75) & 0x1F) as usize + 1 } else { SLOTS };
        port.slots = slots.min(depth).min(SLOTS);
        port.identity = Some((id[20..40].try_into().unwrap(), u64::from_le_bytes(id[200..208].try_into().unwrap())));
    }
    if block::believable(sectors) == 0 {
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
    let mut controllers = Vec::new();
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
        let hba = Regs(phys::phys_to_virt(bar as u64) as usize);
        hba.write(4, hba.read(4) | 0x8000_0000); // AHCI enable
        if hba.read(0x24) & 1 != 0 {
            hba.write(0x28, hba.read(0x28) | 2); // take over from firmware
            hba.wait_clear(0x28, 1, 2);
        }
        let (implemented, cap) = (hba.read(0x0C), hba.read(0));
        // one MSI message for the whole controller; the structure stays for good (the controller keeps its pointers)
        let shared: &'static Hba = alloc::boxed::Box::leak(alloc::boxed::Box::new(Hba {
            regs: hba,
            pending: [const { AtomicU32::new(0) }; 32],
        }));
        let message = f.message_interrupt("ahci", interrupt, shared as *const Hba as u64).is_some();
        for i in 0..32 {
            if implemented & (1 << i) != 0 {
                port_init(
                    Regs(phys::phys_to_virt(bar as u64) as usize + 0x100 + i * 0x80),
                    cap,
                    f,
                    message.then_some((shared, i)),
                );
            }
        }
        if message {
            hba.write(0x08, u32::MAX);
            hba.write(4, hba.read(4) | 2); // global interrupt enable
        }
    }
}
