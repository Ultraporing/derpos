//! USB mass storage: Bulk-Only Transport with SCSI commands (also the 12 byte command blocks of USB floppy drives, UFI,
//! and ATAPI style optical drives), LUN 0, 512 byte blocks, or 2048 byte blocks for CD/DVD/BD drives (read only).
//! One command at a time through a 64 KiB bounce buffer.

use super::xhci::{self, Controller, Error};
use super::{USB, delay_ms};
use crate::block::{BlockDevice, Result};
use crate::cpu::Deadline;
use crate::dma::Dma;
use crate::sync::Mutex;
use crate::task;
use crate::{block, println};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

const BOUNCE: usize = 65536;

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
    input: u8,
    output: u8,
    interface: u8,
    tag: u32,
    /// Bytes per block (512; 2048 on optical drives) and whether commands are padded to 12 bytes (UFI, ATAPI).
    block: usize,
    padded: bool,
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
    io: Dma,     // CBW at 0, CSW at 512, small data at 1024, sense at 2048
    bounce: Dma, // 64 KiB aligned: a TRB must not cross 64 KiB
}

impl Stick {
    fn reset_recovery(&self, c: &mut Controller) {
        let _ = c.control(self.device, 0x21, 0xFF, 0, self.interface as u16, &mut []);
        let _ = c.control(self.device, 0x02, 1, 0, self.input as u16, &mut []);
        let _ = c.control(self.device, 0x02, 1, 0, self.output as u16, &mut []);
    }

    /// One transport command. Ok(true) passed, Ok(false) failed by the device. A stick that fails three commands in
    /// a row (each can take up to 30 s) is left alone for five seconds: the USB lock is not held for minutes.
    fn bot(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
        if self.cooling.as_ref().is_some_and(|d| !d.expired()) {
            return Err("I/O error");
        }
        self.cooling = None;
        let result = self.bot_once(c, command, data, length, read);
        if result.is_ok() {
            self.strikes = 0;
        } else {
            self.strikes += 1;
            if self.strikes >= 3 {
                self.strikes = 0;
                self.cooling = Some(Deadline::after_ms(5000));
            }
        }
        result
    }

    fn bot_once(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
        self.tag = self.tag.wrapping_add(1);
        let cbw = &mut self.io.bytes()[..31];
        cbw.fill(0);
        cbw[..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(&self.tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        cbw[12] = if read { 0x80 } else { 0 };
        cbw[14] = if self.padded { 12 } else { command.len() as u8 };
        cbw[15..15 + command.len()].copy_from_slice(command);
        let io = self.io.addr();
        if c.transfer(self.device, self.output, io, 31, 5000) != Ok(31) {
            self.reset_recovery(c);
            return Err("I/O error");
        }
        if length > 0 {
            let endpoint = if read { self.input } else { self.output };
            // a stall is answered by the status block
            if c.transfer(self.device, endpoint, data, length as u32, 20_000) == Err(Error::Failed) {
                self.reset_recovery(c);
                return Err("I/O error");
            }
        }
        let mut r = c.transfer(self.device, self.input, io + 512, 13, 5000);
        if r == Err(Error::Stalled) {
            r = c.transfer(self.device, self.input, io + 512, 13, 5000);
        }
        let tag = self.tag.to_le_bytes();
        let csw = &self.io.bytes()[512..525];
        // the residue is what the stick did not transfer: more than was asked for is not possible
        let residue = u32::from_le_bytes([csw[8], csw[9], csw[10], csw[11]]) as usize;
        if r != Ok(13) || &csw[..4] != b"USBS" || csw[4..8] != tag || csw[12] > 1 || residue > length {
            self.reset_recovery(c);
            return Err("I/O error");
        }
        Ok(csw[12] == 0)
    }

    /// A SCSI command; on CHECK CONDITION the sense data is fetched.
    fn scsi(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
        let passed = self.bot(c, command, data, length, read)?;
        self.sense = [0; 3];
        if !passed {
            let sense = self.io.addr() + 2048;
            self.sense = [0xFF, 0, 0];
            if self.bot(c, &[0x03, 0, 0, 0, 18, 0], sense, 18, true) == Ok(true) {
                let d = &self.io.bytes()[2048..2062];
                if matches!(d[0] & 0x7F, 0x70 | 0x71) {
                    self.sense = [d[2] & 0x0F, d[12], d[13]];
                }
            }
        }
        Ok(passed)
    }

    /// Size of the medium: (sectors, bytes per block). The reply is the device's word and is checked by the caller.
    fn capacity(&mut self, c: &mut Controller) -> Option<(u64, u32)> {
        let data = self.io.addr() + 1024;
        let capacity10 = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if !(0..3).any(|_| self.scsi(c, &capacity10, data, 8, true) == Ok(true)) {
            return None;
        }
        let reply = &self.io.bytes()[1024..];
        let mut last = u32::from_be_bytes(reply[0..4].try_into().ok()?) as u64;
        let mut block = u32::from_be_bytes(reply[4..8].try_into().ok()?);
        if last == u32::MAX as u64 {
            let capacity16 = [0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0];
            if self.scsi(c, &capacity16, data, 32, true) != Ok(true) {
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

    fn rw(&mut self, c: &mut Controller, lba: u64, count: usize, write: bool) -> Result<()> {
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
        let data = self.bounce.addr();
        // retry once; not after the medium was changed or taken out
        for _ in 0..2 {
            if self.scsi(c, &command[..length], data, count * self.block, !write) == Ok(true) {
                return Ok(());
            }
            if self.medium_trouble(c) {
                return Err(if self.absent { "no medium in the drive" } else { "the medium was changed" });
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
    fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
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
        self.check(lba, buf.len())?;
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

/// Takes the device if it is a SCSI bulk-only stick.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Disk> {
    if c.devices[device].dead {
        return None;
    }
    let interface = xhci::interfaces(&c.devices[device].config)
        .into_iter()
        .find(|i| i.class[0] == 8 && matches!(i.class[1], 2 | 4 | 5 | 6) && i.class[2] == 0x50)?;
    let (input, _) = interface.endpoint(2, true)?;
    let (output, _) = interface.endpoint(2, false)?;
    if c.configure(device, &interface).is_err() {
        println!("usb-storage: configuration failed");
        return None;
    }
    let shared =
        Arc::new(Shared { sectors: AtomicU64::new(0), block: AtomicUsize::new(512), epoch: AtomicU32::new(0) });
    let mut s = Stick {
        controller,
        device,
        generation: c.devices[device].generation,
        input,
        output,
        interface: interface.number,
        tag: 0,
        block: 512,
        padded: interface.class[1] != 6,
        shared: shared.clone(),
        sense: [0; 3],
        removable: false,
        absent: false,
        pending: false,
        strikes: 0,
        cooling: None,
        io: Dma::new(4096)?,
        bounce: Dma::aligned(BOUNCE, BOUNCE)?,
    };
    let data = s.io.addr() + 1024;
    if s.scsi(c, &[0x12, 0, 0, 0, 36, 0], data, 36, true) != Ok(true) || !matches!(s.io.bytes()[1024] & 0x1F, 0 | 5 | 7)
    {
        println!("usb-storage: not a disk");
        return None;
    }
    s.removable = s.io.bytes()[1025] & 0x80 != 0; // RMB
    let mut ready = false;
    for _ in 0..20 {
        // the first answers are often UNIT ATTENTION
        ready = s.scsi(c, &[0; 6], 0, 0, false) == Ok(true);
        if ready || c.devices[device].dead {
            break;
        }
        // a drive without a medium stays a (removable) drive: a disc put in later is found by `look`
        if s.sense[..2] == [2, 0x3A] {
            break;
        }
        delay_ms(100);
    }
    let (sectors, block) = if ready {
        let Some((sectors, block)) = s.capacity(c) else {
            println!("usb-storage: READ CAPACITY failed");
            return None;
        };
        if block != 512 && block != 2048 {
            println!("usb-storage: {block} byte blocks are not supported (512 and 2048 only)");
            return None;
        }
        (sectors, block)
    } else if s.removable && s.sense[..2] == [2, 0x3A] {
        s.absent = true;
        println!("usb-storage: no medium in the drive");
        (0, 512)
    } else {
        println!("usb-storage: medium not ready");
        return None;
    };
    s.block = block as usize;
    shared.block.store(block as usize, Ordering::SeqCst);
    shared.sectors.store(sectors, Ordering::SeqCst);
    let removable = s.removable;
    PLUGGED.lock().push((controller, device, shared.clone()));
    c.devices[device].drivers.push("usb-storage");
    println!("usb-storage: {} MiB, {block} byte blocks", sectors * block as u64 >> 20);
    Some(Disk { stick: Mutex::new(s), shared, removable })
}
