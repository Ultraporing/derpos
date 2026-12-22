//! The e1000 (82540EM, 82545EM), the 82574L (e1000e), the 82576 (igb, advanced receive descriptors) and the I225 and
//! I226 (igc, advanced descriptors, untested on real hardware: QEMU has no model of it), received
//! frames by MSI where the card has it, and the NIC wrapper over them and virtio-net.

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
/// Queue 0's rings: at 0x2800/0x3800 on the e1000 and 82574L, at 0xC000/0xE000 on the 82576 (igb), which also needs
/// its queue enable bit (RXDCTL/TXDCTL); offsets within a ring's registers:
const RING_LOW: usize = 0x00;
const RING_LEN: usize = 0x08;
const RING_HEAD: usize = 0x10;
const RING_TAIL: usize = 0x18;
const RING_CONTROL: usize = 0x28;
const QUEUE_ENABLE: u32 = 1 << 25;
const MDIC: usize = 0x0020;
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
        if nic.igc() {
            // the I225 loads its settings from the NVM after a reset (MAC address, PHY); its internal PHY negotiates by
            // itself once the link is set up: no forced speed or duplex (bits 11 and 12)
            let end = cpu::Deadline::after_ms(20);
            while !end.expired() {
                core::hint::spin_loop();
            }
            nic.write(CTRL, nic.read(CTRL) & !(1 << 11 | 1 << 12) | 1 << 6);
        } else {
            nic.write(CTRL, nic.read(CTRL) | 1 << 6 | 1 << 5); // link up, auto speed
        }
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
            let descriptor = (nic.rx.ptr() as usize + i * 16) as *mut u64;
            unsafe { descriptor.write_volatile(nic.rx_buffers.phys() + (i * BUFFER) as u64) }
        }
        let (rx, tx) = nic.rings();
        nic.write(rx + RING_LOW, nic.rx.phys() as u32);
        nic.write(rx + RING_LOW + 4, (nic.rx.phys() >> 32) as u32);
        nic.write(rx + RING_LEN, (RX * 16) as u32);
        nic.write(rx + RING_HEAD, 0);
        if nic.igb() {
            // SRRCTL: advanced descriptors with one buffer (type 1), 2 KiB buffers; the header address stays 0
            nic.write(rx + 0x0C, 1 << 25 | (BUFFER / 1024) as u32);
            nic.write(rx + RING_CONTROL, nic.read(rx + RING_CONTROL) | QUEUE_ENABLE);
        }
        nic.write(rx + RING_TAIL, (RX - 1) as u32);
        nic.write(RCTL, 1 << 1 | 1 << 15 | 1 << 26); // enable, accept broadcast, strip CRC
        nic.write(tx + RING_LOW, nic.tx.phys() as u32);
        nic.write(tx + RING_LOW + 4, (nic.tx.phys() >> 32) as u32);
        nic.write(tx + RING_LEN, (TX * 16) as u32);
        nic.write(tx + RING_HEAD, 0);
        nic.write(tx + RING_TAIL, 0);
        if nic.igb() {
            nic.write(tx + RING_CONTROL, nic.read(tx + RING_CONTROL) | QUEUE_ENABLE);
            if !nic.igc() {
                nic.restart_autonegotiation();
            }
        }
        nic.write(TCTL, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
        nic.write(TIPG, 0x0060_200A);
        Some(nic)
    }

    pub(super) fn link_up(&self) -> bool {
        self.read(STATUS) & 2 != 0
    }

    /// Advanced descriptors and queue registers at 0xC000/0xE000: the 82576 (igb) and the I225 and I226 (igc).
    fn igb(&self) -> bool {
        matches!(self.model, "igb" | "igc")
    }

    fn igc(&self) -> bool {
        self.model == "igc"
    }

    /// The receive and transmit ring registers of queue 0.
    fn rings(&self) -> (usize, usize) {
        if self.igb() { (0xC000, 0xE000) } else { (0x2800, 0x3800) }
    }

    /// The 82576 brings the link up only after its PHY negotiated: PHY 1, control register 0 = auto-negotiation on
    /// and restarted, full duplex, 1000 Mb/s, written through MDIC.
    fn restart_autonegotiation(&self) {
        self.write(MDIC, 0x1340 | 1 << 21 | 1 << 26);
        let end = cpu::Deadline::after_ms(10);
        while self.read(MDIC) & 1 << 28 == 0 && !end.expired() {
            core::hint::spin_loop();
        }
    }

    pub(super) fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > 1514 {
            return false;
        }
        let slot = self.tx_at;
        let buffer = (self.tx_buffers.ptr() as usize + slot * BUFFER) as *mut u8;
        let length = frame.len().max(60);
        unsafe {
            core::ptr::write_bytes(buffer, 0, length);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
            let descriptor = (self.tx.ptr() as usize + slot * 16) as *mut u8;
            (descriptor as *mut u64).write_volatile(crate::phys::of(buffer));
            if self.igc() {
                // an advanced data descriptor: length, type 3, end of packet, add CRC, report status, extended
                // descriptor; the payload length again in the upper bits of the status word
                let command = length as u32 | 3 << 20 | 1 << 24 | 1 << 25 | 1 << 27 | 1 << 29;
                (descriptor.add(8) as *mut u32).write_volatile(command);
                (descriptor.add(12) as *mut u32).write_volatile((length as u32) << 14);
            } else {
                (descriptor.add(8) as *mut u16).write_volatile(length as u16);
                descriptor.add(11).write_volatile(0x0B); // end of packet, add CRC, report status
                descriptor.add(12).write_volatile(0);
            }
            self.tx_at = (slot + 1) % TX;
            self.write(self.rings().1 + RING_TAIL, self.tx_at as u32);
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
        let descriptor = (self.rx.ptr() as usize + self.rx_at * 16) as *mut u8;
        // legacy write-back: length at 8, status at 12; the 82576 runs advanced descriptors: status at 8, length at
        // 12, written over the buffer address, which is written again before the descriptor goes back
        let (status, length_at) = if self.igb() { (8, 12) } else { (12, 8) };
        unsafe {
            if descriptor.add(status).read_volatile() & 1 == 0 {
                return None;
            }
            let length = (descriptor.add(length_at) as *const u16).read_volatile() as usize;
            let buffer = (self.rx_buffers.ptr() as usize + self.rx_at * BUFFER) as *const u8;
            let frame = core::slice::from_raw_parts(buffer, length.min(BUFFER)).to_vec();
            if self.igb() {
                (descriptor as *mut u64).write_volatile(crate::phys::of(buffer));
                (descriptor.add(8) as *mut u64).write_volatile(0);
            } else {
                descriptor.add(12).write_volatile(0);
            }
            self.write(self.rings().0 + RING_TAIL, self.rx_at as u32);
            self.rx_at = (self.rx_at + 1) % RX;
            Some(frame)
        }
    }
}

pub(super) enum Nic {
    Intel(E1000),
    Virtio(crate::virtio::Net),
    Realtek(super::rtl8139::Rtl8139),
    Usb(crate::usb::EthernetCard),
    #[cfg(feature = "linux-drivers")]
    Linux(crate::lx::net::Card),
}

impl Nic {
    pub(super) fn mac(&self) -> Mac {
        match self {
            Nic::Intel(n) => n.mac,
            Nic::Virtio(n) => n.mac,
            Nic::Realtek(n) => n.mac,
            Nic::Usb(n) => n.mac,
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.mac,
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Nic::Intel(n) => n.model,
            Nic::Virtio(_) => "virtio-net",
            Nic::Realtek(_) => "rtl8139",
            Nic::Usb(_) => "USB Ethernet (CDC ECM)",
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(_) => "network card, Linux driver",
        }
    }

    pub(super) fn link_up(&mut self) -> bool {
        match self {
            Nic::Intel(n) => n.link_up(),
            Nic::Virtio(_) => true,
            Nic::Realtek(n) => n.link_up(),
            Nic::Usb(n) => n.link_up(),
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.link_up(),
        }
    }

    /// Unplugged for good: only USB adapters come and go.
    pub(super) fn gone(&mut self) -> bool {
        match self {
            Nic::Usb(n) => !n.link_up(),
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.gone(),
            _ => false,
        }
    }

    pub(super) fn send(&mut self, frame: &[u8]) -> bool {
        let sent = match self {
            Nic::Intel(n) => n.send(frame),
            Nic::Virtio(n) => n.send(frame),
            Nic::Realtek(n) => n.send(frame),
            Nic::Usb(n) => n.send(frame),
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
            Nic::Realtek(n) => n.receive(),
            Nic::Usb(n) => n.receive(),
            #[cfg(feature = "linux-drivers")]
            Nic::Linux(n) => n.receive(),
        };
        if let Some(f) = &frame {
            super::RECEIVED_BYTES.fetch_add(f.len() as u64, core::sync::atomic::Ordering::Relaxed);
        }
        frame
    }
}
