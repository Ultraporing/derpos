//! A driver for the Realtek RTL8139 (QEMU's `rtl8139`, common in PCs of the late 1990s and 2000s). Registers through
//! the memory BAR; received frames land one after another in one ring buffer, sending uses the card's four transmit
//! slots in turn. It has only a pin interrupt, so it is polled like the e1000.
//!
//! The card is untrusted: a header's length is checked against the frame limits and the ring before anything is
//! copied; a bad header resets the receiver instead of following it.

use super::Mac;
use crate::cpu;
use crate::dma::Dma;
use alloc::vec::Vec;

const IDR0: usize = 0x00;
const TSD0: usize = 0x10;
const TSAD0: usize = 0x20;
const RBSTART: usize = 0x30;
const CMD: usize = 0x37;
const CAPR: usize = 0x38;
const IMR: usize = 0x3C;
const ISR: usize = 0x3E;
const TCR: usize = 0x40;
const RCR: usize = 0x44;
const CONFIG1: usize = 0x52;
const MSR: usize = 0x58;

const CMD_RESET: u8 = 1 << 4;
const CMD_RX: u8 = 1 << 3;
const CMD_TX: u8 = 1 << 2;
const CMD_EMPTY: u8 = 1 << 0;

/// The ring: 8 KiB plus 16 bytes, and room behind it for one frame (WRAP: the card writes a frame past the end
/// instead of wrapping it, so every frame lies in one piece).
const RING: usize = 8192;
const RX_BYTES: usize = RING + 16 + 2048;
const TX_SLOTS: usize = 4;
const TX_BUFFER: usize = 2048;
/// Largest frame with its CRC; smallest is a header-only Ethernet frame with CRC.
const MAX_FRAME: usize = 1518;
const MIN_FRAME: usize = 18;

pub struct Rtl8139 {
    base: usize,
    pub mac: Mac,
    rx: Dma,
    tx: Dma,
    /// Where the next frame's header is, in the ring.
    rx_at: usize,
    tx_at: usize,
}

impl Rtl8139 {
    pub fn matches(id: u32) -> bool {
        id == 0x8139_10EC
    }

    fn read8(&self, reg: usize) -> u8 {
        unsafe { ((self.base + reg) as *const u8).read_volatile() }
    }
    fn write8(&self, reg: usize, value: u8) {
        unsafe { ((self.base + reg) as *mut u8).write_volatile(value) }
    }
    fn write16(&self, reg: usize, value: u16) {
        unsafe { ((self.base + reg) as *mut u16).write_volatile(value) }
    }
    fn read32(&self, reg: usize) -> u32 {
        unsafe { ((self.base + reg) as *const u32).read_volatile() }
    }
    fn write32(&self, reg: usize, value: u32) {
        unsafe { ((self.base + reg) as *mut u32).write_volatile(value) }
    }

    /// `base`: the memory BAR, mapped uncached. None if the card does not come out of reset or the buffers do not
    /// lie below 4 GiB (the card takes 32-bit addresses only).
    pub fn start(base: usize) -> Option<Rtl8139> {
        let rx = Dma::new(RX_BYTES)?;
        let tx = Dma::new(TX_SLOTS * TX_BUFFER)?;
        if rx.addr() + RX_BYTES as u64 > 1 << 32 || tx.addr() + (TX_SLOTS * TX_BUFFER) as u64 > 1 << 32 {
            return None;
        }
        let mut nic = Rtl8139 { base, mac: [0; 6], rx, tx, rx_at: 0, tx_at: 0 };
        nic.write8(CONFIG1, 0); // wake up
        nic.write8(CMD, CMD_RESET);
        let end = cpu::Deadline::after_ms(100);
        while nic.read8(CMD) & CMD_RESET != 0 {
            if end.expired() {
                return None;
            }
            core::hint::spin_loop();
        }
        nic.mac = core::array::from_fn(|i| nic.read8(IDR0 + i));
        if nic.mac == [0; 6] || nic.mac == [0xFF; 6] {
            return None;
        }
        nic.write16(IMR, 0);
        nic.start_receiver();
        for slot in 0..TX_SLOTS {
            nic.write32(TSAD0 + 4 * slot, (nic.tx.addr() + (slot * TX_BUFFER) as u64) as u32);
        }
        nic.write32(TCR, 0x03 << 24); // normal interframe gap, default DMA burst
        Some(nic)
    }

    /// (Re)starts receiving at the start of the ring: broadcast, multicast and own address, WRAP, 8 KiB ring.
    fn start_receiver(&mut self) {
        self.write8(CMD, CMD_TX);
        self.write32(RBSTART, self.rx.addr() as u32);
        self.write32(RCR, 1 << 7 | 1 << 3 | 1 << 2 | 1 << 1);
        self.rx_at = 0;
        self.write16(CAPR, 0u16.wrapping_sub(16));
        self.write8(CMD, CMD_RX | CMD_TX);
    }

    pub fn link_up(&self) -> bool {
        self.read8(MSR) & 1 << 2 == 0 // LINKB: 1 means the link is down
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > MAX_FRAME - 4 {
            return false;
        }
        let slot = self.tx_at;
        let status = TSD0 + 4 * slot;
        // a slot is free once the card owns it again (OWN, bit 13; set after reset)
        let end = cpu::Deadline::after_ms(10);
        while self.read32(status) & 1 << 13 == 0 {
            if end.expired() {
                return false;
            }
            core::hint::spin_loop();
        }
        let length = frame.len().max(60);
        let buffer = &mut self.tx.bytes()[slot * TX_BUFFER..][..length];
        buffer[..frame.len()].copy_from_slice(frame);
        buffer[frame.len()..].fill(0);
        // the size with OWN clear starts the copy; early transmit threshold 0 (8 bytes)
        self.write32(status, length as u32);
        self.tx_at = (slot + 1) % TX_SLOTS;
        true
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        if self.read8(CMD) & CMD_EMPTY != 0 {
            return None;
        }
        let at = self.rx_at;
        let ring = self.rx.addr() as usize;
        let (status, length) = unsafe {
            let header = (ring + at) as *const u16;
            (header.read_volatile(), header.add(1).read_volatile() as usize)
        };
        // receive OK, and a length that fits a frame (with its CRC) and the room behind the header
        if status & 1 == 0 || !(MIN_FRAME..=MAX_FRAME).contains(&length) || at + 4 + length > RX_BYTES {
            self.start_receiver();
            return None;
        }
        let frame = unsafe { core::slice::from_raw_parts((ring + at + 4) as *const u8, length - 4) }.to_vec();
        self.rx_at = (at + 4 + length + 3) & !3;
        if self.rx_at >= RING {
            self.rx_at -= RING;
        }
        self.write16(CAPR, (self.rx_at as u16).wrapping_sub(16));
        self.write16(ISR, 0xFFFF);
        Some(frame)
    }
}
