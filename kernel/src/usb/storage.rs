//! USB mass storage: Bulk-Only Transport with SCSI commands (also the 12 byte command blocks of USB floppy drives, UFI,
//! and ATAPI style optical drives), LUN 0, 512 byte blocks, or 2048 byte blocks for CD/DVD/BD drives (read only).
//! One command at a time through a 64 KiB bounce buffer.

use super::xhci::{self, Controller, Error};
use super::{USB, delay_ms};
use crate::block::{BlockDevice, Result};
use crate::dma::Dma;
use crate::println;
use crate::sync::Mutex;
use crate::task;

const BOUNCE: usize = 65536;

struct Stick {
    controller: usize,
    device: usize,
    input: u8,
    output: u8,
    interface: u8,
    tag: u32,
    /// Bytes per block (512; 2048 on optical drives) and whether commands are padded to 12 bytes (UFI, ATAPI).
    block: usize,
    padded: bool,
    io: Dma,     // CBW at 0, CSW at 512, small data at 1024, sense at 2048
    bounce: Dma, // 64 KiB aligned: a TRB must not cross 64 KiB
}

impl Stick {
    fn reset_recovery(&self, c: &mut Controller) {
        let _ = c.control(self.device, 0x21, 0xFF, 0, self.interface as u16, &mut []);
        let _ = c.control(self.device, 0x02, 1, 0, self.input as u16, &mut []);
        let _ = c.control(self.device, 0x02, 1, 0, self.output as u16, &mut []);
    }

    /// One transport command. Ok(true) passed, Ok(false) failed by the device.
    fn bot(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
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
        if r != Ok(13) || &csw[..4] != b"USBS" || csw[4..8] != tag || csw[12] > 1 {
            self.reset_recovery(c);
            return Err("I/O error");
        }
        Ok(csw[12] == 0)
    }

    /// A SCSI command; on CHECK CONDITION the sense data is fetched.
    fn scsi(&mut self, c: &mut Controller, command: &[u8], data: u64, length: usize, read: bool) -> Result<bool> {
        let passed = self.bot(c, command, data, length, read)?;
        if !passed {
            let sense = self.io.addr() + 2048;
            let _ = self.bot(c, &[0x03, 0, 0, 0, 18, 0], sense, 18, true);
        }
        Ok(passed)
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
        // retry once, e.g. after UNIT ATTENTION
        for _ in 0..2 {
            if self.scsi(c, &command[..length], data, count * self.block, !write) == Ok(true) {
                return Ok(());
            }
        }
        println!("usb-storage: {} failed at LBA {lba}", if write { "write" } else { "read" });
        Err("I/O error")
    }
}

pub struct Disk {
    stick: Mutex<Stick>,
    sectors: u64,
    block: usize,
}

impl Disk {
    /// Pulled out? Its entry is never reused (see `free_entry`), so `dead` stays set.
    fn gone(&self) -> bool {
        let stick = self.stick.lock();
        USB.lock().controllers.get(stick.controller).is_none_or(|c| c.devices[stick.device].dead)
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        if len % self.block != 0 || lba >= self.sectors || (len / self.block) as u64 > self.sectors - lba {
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
        self.block
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        let mut stick = self.stick.lock();
        for chunk in buf.chunks_mut(BOUNCE) {
            // locked per chunk so that a long read does not starve the keyboard
            task::yield_now();
            let mut usb = USB.lock();
            let c = &mut usb.controllers[stick.controller];
            stick.rw(c, lba, chunk.len() / self.block, false)?;
            chunk.copy_from_slice(&stick.bounce.bytes()[..chunk.len()]);
            lba += (chunk.len() / self.block) as u64;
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
            stick.bounce.bytes()[..chunk.len()].copy_from_slice(chunk);
            stick.rw(c, lba, chunk.len() / self.block, true)?;
            lba += (chunk.len() / self.block) as u64;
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
    let mut s = Stick {
        controller,
        device,
        input,
        output,
        interface: interface.number,
        tag: 0,
        block: 512,
        padded: interface.class[1] != 6,
        io: Dma::new(4096)?,
        bounce: Dma::aligned(BOUNCE, BOUNCE)?,
    };
    let data = s.io.addr() + 1024;
    if s.scsi(c, &[0x12, 0, 0, 0, 36, 0], data, 36, true) != Ok(true) || !matches!(s.io.bytes()[1024] & 0x1F, 0 | 5 | 7)
    {
        println!("usb-storage: not a disk");
        return None;
    }
    let mut ready = false;
    for _ in 0..20 {
        // the first answers are often UNIT ATTENTION
        ready = s.scsi(c, &[0; 6], 0, 0, false) == Ok(true);
        if ready || c.devices[device].dead {
            break;
        }
        delay_ms(100);
    }
    if !ready {
        println!("usb-storage: medium not ready");
        return None;
    }
    let capacity10 = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    if !(0..3).any(|_| s.scsi(c, &capacity10, data, 8, true) == Ok(true)) {
        println!("usb-storage: READ CAPACITY failed");
        return None;
    }
    let reply = &s.io.bytes()[1024..];
    let mut last = u32::from_be_bytes(reply[0..4].try_into().ok()?) as u64;
    let mut block = u32::from_be_bytes(reply[4..8].try_into().ok()?);
    if last == u32::MAX as u64 {
        let capacity16 = [0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0];
        if s.scsi(c, &capacity16, data, 32, true) != Ok(true) {
            return None;
        }
        let reply = &s.io.bytes()[1024..];
        last = u64::from_be_bytes(reply[0..8].try_into().ok()?);
        block = u32::from_be_bytes(reply[8..12].try_into().ok()?);
    }
    if block != 512 && block != 2048 {
        println!("usb-storage: {block} byte blocks are not supported (512 and 2048 only)");
        return None;
    }
    s.block = block as usize;
    c.devices[device].drivers.push("usb-storage");
    println!("usb-storage: {} MiB, {block} byte blocks", (last + 1) * block as u64 >> 20);
    Some(Disk { stick: Mutex::new(s), sectors: last + 1, block: block as usize })
}
