//! USB mass storage: UAS (several commands in flight, `uas.rs`) or else Bulk-Only Transport (`bot.rs`) with SCSI
//! commands (also the 12 byte command blocks of USB floppy drives, UFI, and ATAPI style optical drives), LUN 0, 512
//! byte blocks, or 2048 byte blocks for CD/DVD/BD drives (read only). Data goes through bounce buffers of 64 KiB.

use super::USB;
use super::xhci::Controller;
use crate::block::{BlockDevice, Request, Result};
use crate::cpu::Deadline;
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::task;
use crate::{block, println};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

mod bot;
mod probe;
mod queued;
mod transport;
mod uas;

pub use probe::start;
use transport::{Reply, Transport};
pub use uas::selftest;

const BOUNCE: usize = uas::PIECE;

/// The disks that are plugged in, by controller and device entry: what `unplugged` reaches when one is pulled out.
static PLUGGED: crate::sync::Lock<Vec<(usize, usize, Arc<Shared>)>> = crate::sync::Lock::new(Vec::new());

/// The device was pulled out: whoever holds data of its disk (cache, mounted volume) sees a new medium number.
pub fn unplugged(controller: usize, device: usize) {
    PLUGGED.lock().retain(|(c, d, shared)| {
        let gone = (*c, *d) == (controller, device);
        if gone {
            shared.epoch.fetch_add(1, Ordering::SeqCst);
        }
        !gone
    });
}

/// What the disk and its driver state both look at: the size of the medium in the drive and how often it changed.
struct Shared {
    sectors: AtomicU64, // 0 without a medium
    block: AtomicUsize,
    epoch: AtomicU32,
}

struct Stick {
    controller: usize,
    device: usize,
    /// `Device::generation` of the entry when this disk started: another number means another device sits there.
    generation: u32,
    transport: Transport,
    /// Bytes per block (512; 2048 on optical drives).
    block: usize,
    shared: Arc<Shared>,
    /// Sense key, additional sense code and qualifier of the last failed command.
    sense: [u8; 3],
    /// A drive with a changeable medium (optical, floppy): looked at about once a second.
    removable: bool,
    /// No medium in the drive.
    absent: bool,
    /// A new medium was announced (UNIT ATTENTION) but its size is not read yet.
    pending: bool,
    /// Failed commands in a row, and until when the stick is left alone after too many.
    strikes: u8,
    cooling: Option<Deadline>,
    /// Bytes the last command that passed really moved.
    got: usize,
    io: Dma,     // Bulk-Only: CBW at 0, CSW at 512; small data at 1024, sense at 2048
    bounce: Dma, // 64 KiB aligned: a TRB must not cross 64 KiB
}

impl Stick {
    /// One transport command. A stick that fails three commands in
    /// a row (each can take up to 30 s) is left alone for five seconds: the USB lock is not held for minutes.
    fn command(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<Reply> {
        if self.cooling.as_ref().is_some_and(|d| !d.expired()) {
            return Err("I/O error");
        }
        self.cooling = None;
        let result = self.transport.command(c, self.device, &mut self.io, command, data, length, read);
        self.strike(result.is_ok());
        self.absorb();
        result
    }

    /// Counts failed transfers in a row.
    fn strike(&mut self, ok: bool) {
        if ok {
            self.strikes = 0;
        } else {
            self.strikes += 1;
            if self.strikes >= 3 {
                self.strikes = 0;
                self.cooling = Some(Deadline::after_ms(5000));
            }
        }
    }

    /// INQUIRY: is it a disk (or a CD drive)? Also whether its medium can be taken out.
    fn inquiry(&mut self, c: &mut Controller) -> bool {
        let data = self.io.addr() + 1024;
        self.io.bytes()[1024..1060].fill(0xFF);
        let ok = self.scsi(c, &[0x12, 0, 0, 0, 36, 0], data, 36, true) == Ok(true);
        let ok = ok && matches!(self.io.bytes()[1024] & 0x1F, 0 | 5 | 7);
        self.removable = ok && self.io.bytes()[1025] & 0x80 != 0; // RMB
        ok
    }

    /// A SCSI command; on CHECK CONDITION the sense data is fetched.
    fn scsi(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
        // what is left from the command before says nothing about this one
        (self.sense, self.got) = ([0; 3], 0);
        let reply = self.command(c, command, data, length, read)?;
        self.sense = [0; 3];
        match reply {
            Reply::Passed(got) => {
                self.got = got;
                // a block read or write that moved less would hand out what the buffer held before
                if matches!(command[0], 0x28 | 0x2A | 0x88 | 0x8A) && got != length {
                    return Err("I/O error");
                }
                return Ok(true);
            }
            Reply::Failed(Some(sense)) => self.sense = sense,
            Reply::Failed(None) => {
                let sense = self.io.addr() + 2048;
                self.sense = [0xFF, 0, 0];
                if matches!(self.command(c, &[0x03, 0, 0, 0, 18, 0], sense, 18, true), Ok(Reply::Passed(_))) {
                    let d = &self.io.bytes()[2048..2062];
                    if matches!(d[0] & 0x7F, 0x70 | 0x71) {
                        self.sense = [d[2] & 0x0F, d[12], d[13]];
                    }
                }
            }
        }
        Ok(false)
    }

    /// Size of the medium: (sectors, bytes per block). The reply is the device's word and is checked by the caller.
    fn capacity(&mut self, c: &mut Controller) -> Option<(u64, u32)> {
        let data = self.io.addr() + 1024;
        let capacity10 = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        // a short reply would leave what the buffer held before
        if !(0..3).any(|_| self.scsi(c, &capacity10, data, 8, true) == Ok(true) && self.got >= 8) {
            return None;
        }
        let reply = &self.io.bytes()[1024..];
        let mut last = u32::from_be_bytes(reply[0..4].try_into().ok()?) as u64;
        let mut block = u32::from_be_bytes(reply[4..8].try_into().ok()?);
        if last == u32::MAX as u64 {
            let capacity16 = [0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0];
            if self.scsi(c, &capacity16, data, 32, true) != Ok(true) || self.got < 12 {
                return None;
            }
            let reply = &self.io.bytes()[1024..];
            last = u64::from_be_bytes(reply[0..8].try_into().ok()?);
            block = u32::from_be_bytes(reply[8..12].try_into().ok()?);
        }
        Some((block::believable(last.checked_add(1)?), block))
    }

    /// The medium is another one now: whoever holds data of the old one (cache, mounted volume) sees the new number.
    fn change(&mut self) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        block::changed();
    }

    /// No medium in the drive.
    fn gone(&mut self) {
        self.pending = false;
        if !self.absent {
            self.absent = true;
            self.shared.sectors.store(0, Ordering::SeqCst);
            self.change();
            println!("usb-storage: no medium in the drive");
        }
    }

    /// Reads the size of the new medium; stays pending while the drive is not ready (it spins up).
    fn load(&mut self, c: &mut Controller) {
        let Some((sectors, block)) = self.capacity(c) else { return };
        self.absent = false;
        self.pending = false;
        let (sectors, block) = if block == 512 || block == 2048 {
            (sectors, block as usize)
        } else {
            println!("usb-storage: {block} byte blocks are not supported (512 and 2048 only)");
            (0, 512)
        };
        self.block = block;
        self.shared.block.store(block, Ordering::SeqCst);
        self.shared.sectors.store(sectors, Ordering::SeqCst);
        self.change();
        println!("usb-storage: new medium, {} MiB, {block} byte blocks", sectors * block as u64 >> 20);
    }

    /// Asks the drive about its medium (TEST UNIT READY; the answer UNIT ATTENTION means that it was changed, NOT
    /// READY / MEDIUM NOT PRESENT that it was taken out) and keeps `shared` up to date.
    fn look(&mut self, c: &mut Controller) {
        for _ in 0..3 {
            match self.scsi(c, &[0; 6], 0, 0, false) {
                Ok(true) => {
                    if self.pending || self.absent {
                        self.load(c);
                    }
                    return;
                }
                Ok(false) => match self.sense {
                    // MEDIUM MAY HAVE CHANGED, or the drive was reset: ask again, the next answer is the new state
                    [6, 0x28 | 0x29, _] => {
                        self.pending = true;
                        self.change();
                    }
                    [2, 0x3A, _] => return self.gone(), // MEDIUM NOT PRESENT (tray open or closed)
                    _ => return, // becoming ready, or an error that says nothing about the medium
                },
                Err(_) => return,
            }
        }
    }

    /// A failed read or write: true if the sense data is about the medium, which was dealt with. Nothing is
    /// repeated then: the command would reach another medium than the one the caller means.
    fn medium_trouble(&mut self, c: &mut Controller) -> bool {
        match self.sense {
            [6, 0x28 | 0x29, _] => {
                self.pending = true;
                self.change();
                self.look(c);
                true
            }
            [2, 0x3A, _] => {
                self.gone();
                true
            }
            _ => false,
        }
    }

    /// READ or WRITE (10 or, past 2 TiB, 16) and how long the command block is.
    fn rw_command(lba: u64, count: usize, write: bool) -> ([u8; 16], usize) {
        let mut command = [0u8; 16];
        let length = if lba + count as u64 > u32::MAX as u64 {
            command[0] = if write { 0x8A } else { 0x88 };
            command[2..10].copy_from_slice(&lba.to_be_bytes());
            command[10..14].copy_from_slice(&(count as u32).to_be_bytes());
            16
        } else {
            command[0] = if write { 0x2A } else { 0x28 };
            command[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            command[7..9].copy_from_slice(&(count as u16).to_be_bytes());
            10
        };
        (command, length)
    }

    fn rw(&mut self, c: &mut Controller, lba: u64, count: usize, write: bool) -> Result<()> {
        let (command, length) = Stick::rw_command(lba, count, write);
        let data = self.bounce.addr();
        // retry once; not after the medium was changed or taken out
        let epoch = self.epoch();
        for _ in 0..2 {
            let passed = self.scsi(c, &command[..length], data, count * self.block, !write) == Ok(true);
            if (!passed && self.medium_trouble(c)) || self.epoch() != epoch {
                if self.pending {
                    self.look(c);
                }
                return Err(if self.absent { "no medium in the drive" } else { "the medium was changed" });
            }
            if passed {
                return Ok(());
            }
        }
        println!("usb-storage: {} failed at LBA {lba}", if write { "write" } else { "read" });
        Err("I/O error")
    }
}

pub struct Disk {
    stick: Mutex<Stick>,
    shared: Arc<Shared>,
    removable: bool,
    /// UAS: several commands at once.
    queued: bool,
}

impl Disk {
    /// Pulled out, or its entry holds another device by now?
    fn gone(&self) -> bool {
        let stick = self.stick.lock();
        USB.lock().controllers.get(stick.controller).is_none_or(|c| {
            let d = &c.devices[stick.device];
            d.dead || d.generation != stick.generation
        })
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let (sectors, block) = (self.shared.sectors.load(Ordering::SeqCst), self.shared.block.load(Ordering::SeqCst));
        if sectors == 0 {
            return Err("no medium in the drive");
        }
        if len % block != 0 || lba >= sectors || (len / block) as u64 > sectors - lba {
            return Err("access past the end of the disk");
        }
        Ok(())
    }

    /// The pieces `(lba, bytes)` of a read or write, as many at once as the device takes. `data` as for
    /// `Stick::queued`; a result per piece goes to `done`. `epoch` is the medium the caller means: nothing more is
    /// sent once another one is there, and nothing more of a write after a group of it failed.
    fn batch(
        &self,
        pieces: &[(u64, usize)],
        write: bool,
        epoch: u32,
        mut data: impl FnMut(usize, &mut [u8]),
        mut done: impl FnMut(usize, Result<()>),
    ) {
        let mut stick = self.stick.lock();
        let depth = stick.depth();
        let mut failed = false;
        for (g, group) in pieces.chunks(depth).enumerate() {
            // locked per group so that a long transfer does not starve the keyboard
            task::yield_now();
            let mut usb = USB.lock();
            let c = &mut usb.controllers[stick.controller];
            let results = if stick.epoch() != epoch || stick.block != self.sector_size() || stick.absent {
                alloc::vec![Err("the medium was changed"); group.len()]
            } else if write && failed {
                alloc::vec![Err("I/O error"); group.len()]
            } else {
                stick.queued(c, group, write, |n, buffer| data(g * depth + n, buffer))
            };
            failed |= results.iter().any(Result::is_err);
            results.into_iter().enumerate().for_each(|(n, r)| done(g * depth + n, r));
        }
    }
}

impl BlockDevice for Disk {
    fn present(&self) -> bool {
        !self.gone()
    }
    fn sector_size(&self) -> usize {
        self.shared.block.load(Ordering::SeqCst)
    }
    fn sector_count(&self) -> u64 {
        self.shared.sectors.load(Ordering::SeqCst)
    }
    /// Every USB disk has a number that changes when it is pulled out (a stick has no medium to change, but it can
    /// go): a volume mounted from it is then dropped at once instead of failing at every access.
    fn medium(&self) -> Option<u32> {
        Some(self.shared.epoch.load(Ordering::SeqCst))
    }
    fn poll_medium(&self) {
        if !self.removable {
            return;
        }
        // a transfer in progress is its own check: the next look is soon enough
        let Some(mut stick) = self.stick.try_lock() else { return };
        let Some(mut usb) = USB.try_lock() else { return };
        let Some(c) = usb.controllers.get_mut(stick.controller) else { return };
        if !c.devices[stick.device].dead && c.devices[stick.device].generation == stick.generation {
            stick.look(c);
        }
    }
    fn eject(&self) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let mut stick = self.stick.lock();
        let mut usb = USB.lock();
        let c = &mut usb.controllers[stick.controller];
        // what is cached in the drive, then allow removal and open the tray (START STOP UNIT: LoEj)
        let _ = stick.scsi(c, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false);
        let _ = stick.scsi(c, &[0x1E, 0, 0, 0, 0, 0], 0, 0, false);
        if stick.scsi(c, &[0x1B, 0, 0, 0, 0x02, 0], 0, 0, false) != Ok(true) {
            return Err("the drive cannot eject this medium");
        }
        stick.gone();
        Ok(())
    }
    fn read_many(&self, requests: &mut [Request<'_>]) {
        if !self.queued {
            return block::read_each(self, requests);
        }
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        let mut pieces = Vec::new();
        let mut places = Vec::new(); // (request, offset) of each piece
        for (i, r) in requests.iter_mut().enumerate() {
            r.result = self.check(r.lba, r.buf.len());
            if r.result.is_err() {
                continue;
            }
            let block = self.sector_size();
            for at in (0..r.buf.len()).step_by(BOUNCE) {
                pieces.push((r.lba + (at / block) as u64, BOUNCE.min(r.buf.len() - at)));
                places.push((i, at));
            }
        }
        let requests = core::cell::RefCell::new(requests);
        self.batch(
            &pieces,
            false,
            epoch,
            |n, data| {
                let (i, at) = places[n];
                requests.borrow_mut()[i].buf[at..at + data.len()].copy_from_slice(data);
            },
            |n, result| {
                if result.is_err() {
                    requests.borrow_mut()[places[n].0].result = result;
                }
            },
        );
    }
    fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        if self.queued {
            let mut request = [Request::new(lba, buf)];
            self.read_many(&mut request);
            return request[0].result;
        }
        let mut stick = self.stick.lock();
        for chunk in buf.chunks_mut(BOUNCE) {
            // locked per chunk so that a long read does not starve the keyboard
            task::yield_now();
            let mut usb = USB.lock();
            let c = &mut usb.controllers[stick.controller];
            if stick.block != self.sector_size() || stick.absent {
                return Err("the medium was changed");
            }
            let block = stick.block;
            stick.rw(c, lba, chunk.len() / block, false)?;
            chunk.copy_from_slice(&stick.bounce.bytes()[..chunk.len()]);
            lba += (chunk.len() / block) as u64;
        }
        Ok(())
    }
    fn write(&self, mut lba: u64, buf: &[u8]) -> Result<()> {
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        self.check(lba, buf.len())?;
        if self.queued {
            let block = self.sector_size();
            let pieces: Vec<_> = buf
                .chunks(BOUNCE)
                .enumerate()
                .map(|(n, chunk)| (lba + (n * BOUNCE / block) as u64, chunk.len()))
                .collect();
            let mut first = Ok(());
            let fill = |n: usize, data: &mut [u8]| data.copy_from_slice(&buf[n * BOUNCE..][..data.len()]);
            self.batch(&pieces, true, epoch, fill, |_, result| first = first.and(result));
            return first;
        }
        let mut stick = self.stick.lock();
        for chunk in buf.chunks(BOUNCE) {
            task::yield_now();
            let mut usb = USB.lock();
            let c = &mut usb.controllers[stick.controller];
            if stick.block != self.sector_size() || stick.absent {
                return Err("the medium was changed");
            }
            let block = stick.block;
            stick.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            stick.rw(c, lba, chunk.len() / block, true)?;
            lba += (chunk.len() / block) as u64;
        }
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let mut stick = self.stick.lock();
        let mut usb = USB.lock();
        let c = &mut usb.controllers[stick.controller];
        // SYNCHRONIZE CACHE(10); sticks without a cache may reject it
        stick.scsi(c, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false).map(|_| ())
    }
}
