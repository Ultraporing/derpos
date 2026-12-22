//! Virtio devices on PCI, through the modern interface (also found on "transitional" devices): finding the
//! configuration structures, the start-up handshake and split virtqueues. A queue can signal through an MSI-X entry
//! (the network card's receive queue does); the display's control queue is polled, its answers come within
//! microseconds. The network card (`net`) and the display (`gpu`) build on it.

pub mod gpu;
pub mod net;

pub use net::Net;

use crate::dma::Dma;
use crate::{cpu, pci};
use core::sync::atomic::{Ordering, fence};

const STATUS_ACK: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;

/// "No MSI-X entry" for a queue or the configuration.
pub const NO_VECTOR: u16 = 0xFFFF;

/// Descriptor flags.
const NEXT: u16 = 1;
const WRITE: u16 = 2;

pub(crate) unsafe fn read8(a: usize) -> u8 {
    unsafe { (a as *const u8).read_volatile() }
}
pub(crate) unsafe fn read16(a: usize) -> u16 {
    unsafe { (a as *const u16).read_volatile() }
}
pub(crate) unsafe fn read32(a: usize) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}
pub(crate) unsafe fn write8(a: usize, v: u8) {
    unsafe { (a as *mut u8).write_volatile(v) }
}
pub(crate) unsafe fn write16(a: usize, v: u16) {
    unsafe { (a as *mut u16).write_volatile(v) }
}
pub(crate) unsafe fn write32(a: usize, v: u32) {
    unsafe { (a as *mut u32).write_volatile(v) }
}
pub(crate) unsafe fn write64(a: usize, v: u64) {
    unsafe {
        write32(a, v as u32);
        write32(a + 4, (v >> 32) as u32);
    }
}

/// The address of a memory BAR.
fn bar_address(f: pci::Function, bar: u32) -> Option<usize> {
    if bar > 5 {
        return None;
    }
    let low = f.read(0x10 + 4 * bar);
    if low & 1 != 0 {
        return None; // an I/O BAR
    }
    let mut address = (low & !0xF) as u64;
    if low & 6 == 4 {
        address |= (f.read(0x14 + 4 * bar) as u64) << 32;
    }
    (address != 0).then_some(crate::phys::phys_to_virt(address) as usize)
}

/// Where the configuration structures of one device lie.
pub struct Transport {
    common: usize,
    notify: usize,
    multiplier: usize,
    /// The device's own configuration.
    pub device: usize,
}

impl Transport {
    /// Switches on memory access and bus mastering and reads the capabilities.
    pub fn find(f: pci::Function) -> Option<Transport> {
        f.write(4, f.read(4) & 0xFFFF | 6); // memory space and bus master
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
        Some(Transport { common: common?, notify: notify?, multiplier, device: device? })
    }

    /// Resets the device and waits until it says so.
    pub fn reset(&self) -> bool {
        unsafe {
            write8(self.common + 20, 0);
            let end = cpu::Deadline::after_ms(100);
            while read8(self.common + 20) != 0 {
                if end.expired() {
                    return false;
                }
            }
        }
        true
    }

    /// Reset and handshake up to the queues: VERSION_1 (bit 32) is required, of the low 32 feature bits only those
    /// in `wanted` that the device offers are taken.
    pub fn begin(&self, wanted: u32) -> Option<()> {
        let common = self.common;
        if !self.reset() {
            return None;
        }
        unsafe {
            write8(common + 20, STATUS_ACK);
            write8(common + 20, STATUS_ACK | STATUS_DRIVER);
            write32(common, 1);
            if read32(common + 4) & 1 == 0 {
                return None;
            }
            write32(common, 0);
            let low = read32(common + 4) & wanted;
            write32(common + 8, 0);
            write32(common + 12, low);
            write32(common + 8, 1);
            write32(common + 12, 1);
            write8(common + 20, STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
            (read8(common + 20) & STATUS_FEATURES_OK != 0).then_some(())
        }
    }

    /// Configuration changes raise no interrupt (msix_config); only queues do, where they were given an entry.
    pub fn no_config_vector(&self) {
        unsafe { write16(self.common + 16, NO_VECTOR) }
    }

    /// The queues are set up: the device may work.
    pub fn ready(&self) {
        unsafe { write8(self.common + 20, STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK) }
    }
}

/// One split virtqueue: descriptors, the available ring (ours) and the used ring (the device's), with one buffer
/// of `buffer_size` bytes for each descriptor.
pub struct Queue {
    descriptors: Dma,
    available: Dma,
    used: Dma,
    buffers: Dma,
    pub size: usize,
    buffer_size: usize,
    notify: usize,
    last_used: u16,
    pub next_available: u16,
}

impl Queue {
    /// Queue `index` with `size` entries (a power of two), fewer if the device offers fewer.
    pub fn new(t: &Transport, index: u16, size: usize, buffer_size: usize) -> Option<Queue> {
        Queue::with_vector(t, index, size, buffer_size, NO_VECTOR).map(|q| q.0)
    }

    /// The same, and the queue signals used buffers through entry `vector` of the device's MSI-X table (which the
    /// caller has enabled). The second value is false if the device refused the entry: the queue is then polled.
    pub fn with_vector(
        t: &Transport,
        index: u16,
        size: usize,
        buffer_size: usize,
        vector: u16,
    ) -> Option<(Queue, bool)> {
        let common = t.common;
        unsafe {
            write16(common + 22, index); // queue_select
            write16(common + 26, vector); // queue_msix_vector, before the queue is enabled
            let signals = vector != NO_VECTOR && read16(common + 26) == vector;
            let offered = read16(common + 24) as usize;
            if offered == 0 {
                return None;
            }
            let size = size.min(offered);
            if !size.is_power_of_two() {
                return None;
            }
            write16(common + 24, size as u16); // queue_size
            let queue = Queue {
                descriptors: Dma::aligned(16 * size, 16)?,
                available: Dma::aligned(6 + 2 * size, 2)?,
                used: Dma::aligned(6 + 8 * size, 4)?,
                buffers: Dma::new(size * buffer_size)?,
                size,
                buffer_size,
                notify: t.notify + read16(common + 30) as usize * t.multiplier,
                last_used: 0,
                next_available: 0,
            };
            write64(common + 32, queue.descriptors.phys());
            write64(common + 40, queue.available.phys());
            write64(common + 48, queue.used.phys());
            write16(common + 28, 1); // queue_enable
            Some((queue, signals))
        }
    }

    /// Where the device's used ring lies: its index (offset 2) grows with every buffer the device hands back.
    /// The used index up to which `pop` has taken answers.
    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    pub fn used_ring(&self) -> usize {
        self.used.ptr() as usize
    }

    pub fn buffer(&self, slot: usize) -> *mut u8 {
        (self.buffers.ptr() as usize + (slot % self.size) * self.buffer_size) as *mut u8
    }

    pub fn buffer_size(&self) -> usize {
        self.buffer_size
    }

    /// Descriptor `slot` describes `length` bytes of its buffer; `next` chains another one after it.
    pub fn descriptor(&self, slot: usize, length: usize, device_writes: bool, next: Option<usize>) {
        let slot = slot % self.size;
        let at = (self.descriptors.ptr() as usize + slot * 16) as *mut u8;
        let flags = if device_writes { WRITE } else { 0 } | if next.is_some() { NEXT } else { 0 };
        unsafe {
            (at as *mut u64).write_volatile(crate::phys::of(self.buffer(slot)));
            (at.add(8) as *mut u32).write_volatile(length.min(self.buffer_size) as u32);
            (at.add(12) as *mut u16).write_volatile(flags);
            (at.add(14) as *mut u16).write_volatile(next.map_or(0, |n| (n % self.size) as u16));
        }
    }

    /// Hands the chain starting at descriptor `slot` to the device.
    pub fn push(&mut self, slot: usize) {
        let ring = self.available.ptr() as usize;
        unsafe {
            ((ring + 4 + 2 * (self.next_available as usize % self.size)) as *mut u16).write_volatile(slot as u16);
            fence(Ordering::SeqCst);
            self.next_available = self.next_available.wrapping_add(1);
            ((ring + 2) as *mut u16).write_volatile(self.next_available);
            fence(Ordering::SeqCst);
        }
    }

    pub fn notify(&self) {
        unsafe { write16(self.notify, 0) }
    }

    /// The next chain the device has finished: the id it reports (not checked) and the length it wrote.
    pub fn pop(&mut self) -> Option<(usize, usize)> {
        let ring = self.used.ptr() as usize;
        unsafe {
            fence(Ordering::SeqCst);
            if ((ring + 2) as *const u16).read_volatile() == self.last_used {
                return None;
            }
            let element = ring + 4 + 8 * (self.last_used as usize % self.size);
            let id = (element as *const u32).read_volatile() as usize;
            let length = ((element + 4) as *const u32).read_volatile() as usize;
            self.last_used = self.last_used.wrapping_add(1);
            Some((id, length))
        }
    }
}
