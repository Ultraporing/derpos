//! A driver for virtio network cards (the modern PCI interface, also found on
//! "transitional" devices such as QEMU's default `virtio-net-pci`). Polled.
//! One receive and one transmit queue, one buffer per descriptor.

use crate::dma::Dma;
use crate::{cpu, pci};
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

const QUEUE: usize = 32;
const BUFFER: usize = 2048;
const HEADER: usize = 12; // virtio_net_hdr with num_buffers, all zero for us

const STATUS_ACK: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;

/// One virtqueue: descriptors, the available ring (ours) and the used ring (the device's).
struct Queue {
    descriptors: Dma,
    available: Dma,
    used: Dma,
    buffers: Dma,
    notify: usize,
    last_used: u16,
    next_available: u16,
}

impl Queue {
    fn new(common: usize, index: u16, notify_base: usize, multiplier: usize) -> Option<Queue> {
        unsafe {
            write16(common + 22, index); // queue_select
            if read16(common + 24) == 0 {
                return None;
            }
            write16(common + 24, QUEUE as u16); // queue_size
            let queue = Queue {
                descriptors: Dma::aligned(16 * QUEUE, 16)?,
                available: Dma::aligned(6 + 2 * QUEUE, 2)?,
                used: Dma::aligned(6 + 8 * QUEUE, 4)?,
                buffers: Dma::new(QUEUE * BUFFER)?,
                notify: notify_base + read16(common + 30) as usize * multiplier,
                last_used: 0,
                next_available: 0,
            };
            write64(common + 32, queue.descriptors.addr());
            write64(common + 40, queue.available.addr());
            write64(common + 48, queue.used.addr());
            write16(common + 28, 1); // queue_enable
            Some(queue)
        }
    }

    fn buffer(&self, slot: usize) -> *mut u8 {
        (self.buffers.addr() as usize + slot * BUFFER) as *mut u8
    }

    fn descriptor(&self, slot: usize, length: usize, device_writes: bool) {
        let at = (self.descriptors.addr() as usize + slot * 16) as *mut u8;
        unsafe {
            (at as *mut u64).write_volatile(self.buffer(slot) as u64);
            (at.add(8) as *mut u32).write_volatile(length as u32);
            (at.add(12) as *mut u16).write_volatile(if device_writes { 2 } else { 0 });
            (at.add(14) as *mut u16).write_volatile(0);
        }
    }

    /// Hands descriptor `slot` to the device.
    fn push(&mut self, slot: usize) {
        let ring = self.available.addr() as usize;
        unsafe {
            ((ring + 4 + 2 * (self.next_available as usize % QUEUE)) as *mut u16).write_volatile(slot as u16);
            fence(Ordering::SeqCst);
            self.next_available = self.next_available.wrapping_add(1);
            ((ring + 2) as *mut u16).write_volatile(self.next_available);
            fence(Ordering::SeqCst);
        }
    }

    fn notify(&self) {
        unsafe { write16(self.notify, 0) }
    }

    /// The next buffer the device has finished: its slot and the length it used.
    fn pop(&mut self) -> Option<(usize, usize)> {
        let ring = self.used.addr() as usize;
        unsafe {
            fence(Ordering::SeqCst);
            if ((ring + 2) as *const u16).read_volatile() == self.last_used {
                return None;
            }
            let element = ring + 4 + 8 * (self.last_used as usize % QUEUE);
            let slot = (element as *const u32).read_volatile() as usize;
            let length = ((element + 4) as *const u32).read_volatile() as usize;
            self.last_used = self.last_used.wrapping_add(1);
            Some((slot % QUEUE, length))
        }
    }
}

pub struct Net {
    pub mac: [u8; 6],
    receive: Queue,
    transmit: Queue,
}

unsafe fn read8(a: usize) -> u8 {
    unsafe { (a as *const u8).read_volatile() }
}
unsafe fn read16(a: usize) -> u16 {
    unsafe { (a as *const u16).read_volatile() }
}
unsafe fn read32(a: usize) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}
unsafe fn write8(a: usize, v: u8) {
    unsafe { (a as *mut u8).write_volatile(v) }
}
unsafe fn write16(a: usize, v: u16) {
    unsafe { (a as *mut u16).write_volatile(v) }
}
unsafe fn write32(a: usize, v: u32) {
    unsafe { (a as *mut u32).write_volatile(v) }
}
unsafe fn write64(a: usize, v: u64) {
    unsafe {
        write32(a, v as u32);
        write32(a + 4, (v >> 32) as u32);
    }
}

/// The address of a memory BAR.
fn bar_address(f: pci::Function, bar: u32) -> Option<usize> {
    let low = f.read(0x10 + 4 * bar);
    if low & 1 != 0 {
        return None; // an I/O BAR
    }
    let mut address = (low & !0xF) as u64;
    if low & 6 == 4 {
        address |= (f.read(0x14 + 4 * bar) as u64) << 32;
    }
    (address != 0).then_some(address as usize)
}

impl Net {
    /// Is this PCI function a virtio network card?
    pub fn matches(f: pci::Function) -> bool {
        matches!(f.read(0), 0x1000_1AF4 | 0x1041_1AF4)
    }

    pub fn start(f: pci::Function) -> Option<Net> {
        f.write(4, f.read(4) & 0xFFFF | 6); // memory space and bus master
        // the capabilities: where the configuration structures are
        let (mut common, mut notify, mut device, mut multiplier) = (None, None, None, 0);
        if f.read(4) >> 16 & 0x10 == 0 {
            return None;
        }
        let mut at = f.read(0x34) & 0xFC;
        for _ in 0..48 {
            if at < 0x40 {
                break;
            }
            let header = f.read(at);
            if header & 0xFF == 9 {
                let (kind, bar) = ((header >> 24) as u8, f.read(at + 4) & 0xFF);
                let offset = f.read(at + 8) as usize;
                if let Some(base) = bar_address(f, bar) {
                    match kind {
                        1 => common = Some(base + offset),
                        2 => {
                            notify = Some(base + offset);
                            multiplier = f.read(at + 16) as usize;
                        }
                        4 => device = Some(base + offset),
                        _ => {}
                    }
                }
            }
            at = (header >> 8) & 0xFC;
        }
        let (common, notify, device) = (common?, notify?, device?);
        unsafe {
            write8(common + 20, 0); // reset
            let end = cpu::Deadline::after_ms(100);
            while read8(common + 20) != 0 {
                if end.expired() {
                    return None;
                }
            }
            write8(common + 20, STATUS_ACK);
            write8(common + 20, STATUS_ACK | STATUS_DRIVER);
            // features: VERSION_1 (bit 32) is required; MAC (bit 5) is used
            write32(common, 1);
            if read32(common + 4) & 1 == 0 {
                return None;
            }
            write32(common, 0);
            let low = read32(common + 4) & 1 << 5;
            write32(common + 8, 0);
            write32(common + 12, low);
            write32(common + 8, 1);
            write32(common + 12, 1);
            write8(common + 20, STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
            if read8(common + 20) & STATUS_FEATURES_OK == 0 {
                return None;
            }
            let mut receive = Queue::new(common, 0, notify, multiplier)?;
            let transmit = Queue::new(common, 1, notify, multiplier)?;
            for slot in 0..QUEUE {
                receive.descriptor(slot, BUFFER, true);
                receive.push(slot);
            }
            write8(common + 20, STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
            receive.notify();
            let mut mac = [0u8; 6];
            for (i, byte) in mac.iter_mut().enumerate() {
                *byte = read8(device + i);
            }
            (mac != [0; 6]).then_some(Net { mac, receive, transmit })
        }
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUFFER - HEADER {
            return false;
        }
        let slot = self.transmit.next_available as usize % QUEUE;
        unsafe {
            let buffer = self.transmit.buffer(slot);
            core::ptr::write_bytes(buffer, 0, HEADER);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer.add(HEADER), frame.len());
        }
        self.transmit.descriptor(slot, HEADER + frame.len(), false);
        self.transmit.push(slot);
        self.transmit.notify();
        let end = cpu::Deadline::after_ms(100);
        loop {
            if self.transmit.pop().is_some() {
                return true;
            }
            if end.expired() {
                return false;
            }
        }
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        let (slot, length) = self.receive.pop()?;
        let frame = if length > HEADER {
            let data = unsafe {
                core::slice::from_raw_parts(
                    self.receive.buffer(slot).add(HEADER),
                    (length - HEADER).min(BUFFER - HEADER),
                )
            };
            Some(data.to_vec())
        } else {
            None
        };
        self.receive.descriptor(slot, BUFFER, true);
        self.receive.push(slot);
        self.receive.notify();
        frame.or_else(|| self.receive())
    }
}
