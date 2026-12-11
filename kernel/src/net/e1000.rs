//! The e1000 (82540EM, 82545EM) and the 82574L (e1000e, legacy descriptors, MSI for received frames), and the NIC
//! wrapper over them and virtio-net.

use super::*;
use crate::irq::Claim;
use crate::pci;
use core::sync::atomic::{AtomicUsize, Ordering};

pub(super) const RX: usize = 32;
pub(super) const TX: usize = 8;
pub(super) const BUFFER: usize = 2048;

// registers
pub(super) const CTRL: usize = 0x0000;
pub(super) const STATUS: usize = 0x0008;
pub(super) const ICR: usize = 0x00C0;
pub(super) const IMS: usize = 0x00D0;
pub(super) const IMC: usize = 0x00D8;
pub(super) const RCTL: usize = 0x0100;
pub(super) const TCTL: usize = 0x0400;
pub(super) const TIPG: usize = 0x0410;
pub(super) const RDBAL: usize = 0x2800;
pub(super) const RDLEN: usize = 0x2808;
pub(super) const RDH: usize = 0x2810;
pub(super) const RDT: usize = 0x2818;
pub(super) const TDBAL: usize = 0x3800;
pub(super) const TDLEN: usize = 0x3808;
pub(super) const TDH: usize = 0x3810;
pub(super) const TDT: usize = 0x3818;
pub(super) const MTA: usize = 0x5200;
pub(super) const RAL0: usize = 0x5400;

/// The Intel e1000.
pub(super) struct E1000 {
    base: usize,
    mac: Mac,
    rx: Dma,
    rx_buffers: Dma,
    tx: Dma,
    tx_buffers: Dma,
    rx_at: usize,
    tx_at: usize,
    /// "e1000" or "e1000e" (82574L, run with legacy descriptors like the e1000)
    model: &'static str,
}

/// The card's register base for the handler (one card in use).
static BASE: AtomicUsize = AtomicUsize::new(0);

/// MSI handler: reading ICR clears the causes; a message with none pending is not the card's.
fn received(_: u64) -> Claim {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return Claim::NotMine;
    }
    // SAFETY: the card's registers stay mapped once it runs
    let causes = unsafe { ((base + ICR) as *const u32).read_volatile() };
    if causes & RX_CAUSES == 0 {
        return if causes == 0 { Claim::NotMine } else { Claim::Quiet };
    }
    super::arrived()
}

/// Receiver timer (a frame is in memory) and receive overrun.
const RX_CAUSES: u32 = 1 << 7 | 1 << 6;

impl E1000 {
    pub(super) fn read(&self, reg: usize) -> u32 {
        unsafe { ((self.base + reg) as *const u32).read_volatile() }
    }

    pub(super) fn write(&self, reg: usize, value: u32) {
        unsafe { ((self.base + reg) as *mut u32).write_volatile(value) }
    }

    /// Received frames raise an MSI message where the card has MSI (the 82574L; the 82540EM has only a pin, which
    /// stays off and the card is polled).
    pub(super) fn interrupt(&self, f: pci::Function) {
        BASE.store(self.base, Ordering::Release);
        if f.capability(0x05).is_some() && f.msi_interrupt(self.model, received, 0).is_some() {
            self.read(ICR);
            self.write(IMS, RX_CAUSES);
            super::set_interrupt(true);
        }
    }

    pub(super) fn start(base: usize, model: &'static str) -> Option<E1000> {
        let mut nic = E1000 {
            base,
            mac: [0; 6],
            rx: Dma::new(RX * 16)?,
            rx_buffers: Dma::new(RX * BUFFER)?,
            tx: Dma::new(TX * 16)?,
            tx_buffers: Dma::new(TX * BUFFER)?,
            rx_at: 0,
            tx_at: 0,
            model,
        };
        nic.write(IMC, !0);
        nic.write(CTRL, nic.read(CTRL) | 1 << 26); // reset
        let end = cpu::Deadline::after_ms(100);
        while nic.read(CTRL) & 1 << 26 != 0 {
            if end.expired() {
                return None;
            }
        }
        nic.write(IMC, !0);
        nic.write(CTRL, nic.read(CTRL) | 1 << 6 | 1 << 5); // link up, auto speed
        let (low, high) = (nic.read(RAL0), nic.read(RAL0 + 4));
        nic.mac = [low as u8, (low >> 8) as u8, (low >> 16) as u8, (low >> 24) as u8, high as u8, (high >> 8) as u8];
        if nic.mac == [0; 6] {
            return None;
        }
        for i in 0..128 {
            nic.write(MTA + 4 * i, 0);
        }
        // receive ring: every descriptor points at its buffer
        for i in 0..RX {
            let descriptor = (nic.rx.addr() + i as u64 * 16) as *mut u64;
            unsafe { descriptor.write_volatile(nic.rx_buffers.addr() + (i * BUFFER) as u64) }
        }
        nic.write(RDBAL, nic.rx.addr() as u32);
        nic.write(RDBAL + 4, (nic.rx.addr() >> 32) as u32);
        nic.write(RDLEN, (RX * 16) as u32);
        nic.write(RDH, 0);
        nic.write(RDT, (RX - 1) as u32);
        nic.write(RCTL, 1 << 1 | 1 << 15 | 1 << 26); // enable, accept broadcast, strip CRC
        nic.write(TDBAL, nic.tx.addr() as u32);
        nic.write(TDBAL + 4, (nic.tx.addr() >> 32) as u32);
        nic.write(TDLEN, (TX * 16) as u32);
        nic.write(TDH, 0);
        nic.write(TDT, 0);
        nic.write(TCTL, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
        nic.write(TIPG, 0x0060_200A);
        Some(nic)
    }

    pub(super) fn link_up(&self) -> bool {
        self.read(STATUS) & 2 != 0
    }

    pub(super) fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > 1514 {
            return false;
        }
        let slot = self.tx_at;
        let buffer = (self.tx_buffers.addr() as usize + slot * BUFFER) as *mut u8;
        let length = frame.len().max(60);
        unsafe {
            core::ptr::write_bytes(buffer, 0, length);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
            let descriptor = (self.tx.addr() as usize + slot * 16) as *mut u8;
            (descriptor as *mut u64).write_volatile(buffer as u64);
            (descriptor.add(8) as *mut u16).write_volatile(length as u16);
            descriptor.add(11).write_volatile(0x0B); // end of packet, add CRC, report status
            descriptor.add(12).write_volatile(0);
            self.tx_at = (slot + 1) % TX;
            self.write(TDT, self.tx_at as u32);
            let end = cpu::Deadline::after_ms(100);
            while descriptor.add(12).read_volatile() & 1 == 0 {
                if end.expired() {
                    return false;
                }
            }
        }
        true
    }

    /// The next received frame, if any.
    pub(super) fn receive(&mut self) -> Option<Vec<u8>> {
        let descriptor = (self.rx.addr() as usize + self.rx_at * 16) as *mut u8;
        unsafe {
            if descriptor.add(12).read_volatile() & 1 == 0 {
                return None;
            }
            let length = (descriptor.add(8) as *const u16).read_volatile() as usize;
            let buffer = (self.rx_buffers.addr() as usize + self.rx_at * BUFFER) as *const u8;
            let frame = core::slice::from_raw_parts(buffer, length.min(BUFFER)).to_vec();
            descriptor.add(12).write_volatile(0);
            self.write(RDT, self.rx_at as u32);
            self.rx_at = (self.rx_at + 1) % RX;
            Some(frame)
        }
    }
}

pub(super) enum Nic {
    Intel(E1000),
    Virtio(crate::virtio::Net),
    #[cfg(feature = "linux-drivers")]
    Linux(crate::lx::net::Card),
}

impl Nic {
    pub(super) fn mac(&self) -> Mac {
        match self {
            Nic::Intel(n) => n.mac,
            Nic::Virtio(n) => n.mac,
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.mac,
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Nic::Intel(n) => n.model,
            Nic::Virtio(_) => "virtio-net",
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(_) => "Intel e1000 family, Linux driver",
        }
    }

    pub(super) fn link_up(&self) -> bool {
        match self {
            Nic::Intel(n) => n.link_up(),
            Nic::Virtio(_) => true,
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.link_up(),
        }
    }

    pub(super) fn send(&mut self, frame: &[u8]) -> bool {
        let sent = match self {
            Nic::Intel(n) => n.send(frame),
            Nic::Virtio(n) => n.send(frame),
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.send(frame),
        };
        if sent {
            super::SENT_BYTES.fetch_add(frame.len() as u64, core::sync::atomic::Ordering::Relaxed);
        }
        sent
    }

    pub(super) fn receive(&mut self) -> Option<Vec<u8>> {
        let frame = match self {
            Nic::Intel(n) => n.receive(),
            Nic::Virtio(n) => n.receive(),
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.receive(),
        };
        if let Some(f) = &frame {
            super::RECEIVED_BYTES.fetch_add(f.len() as u64, core::sync::atomic::Ordering::Relaxed);
        }
        frame
    }
}
