//! A virtio network card with the legacy PCI interface (queue 0 receives, queue 1 sends), connected to the guest's
//! own network (`nat`). The queues are hostile (`queue`), and the work per call is bounded. Uses nothing of the
//! kernel, so `derptool` tests it.

extern crate alloc;

use super::guestmem::Mem;
use super::nat::{GUEST_MAC, Ip, Nat, Out};
use super::queue::{Chain, QUEUE, Rings, Segment, put};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// The virtio header in front of every frame.
const HEADER: usize = 10;
const FRAME_MAX: usize = 1514;
/// Frames that wait for a buffer of the guest; more are dropped.
const WAITING: usize = 64;
/// Frames per call, in each direction.
const BUDGET: usize = 32;
const F_MAC: u32 = 1 << 5;

/// The host's side of the guest's network.
pub trait Link {
    /// The host's address and name server; `None` without a network.
    fn host(&mut self) -> Option<(Ip, Ip)>;
    /// An IPv4 packet with the host's address as its source.
    fn send(&mut self, packet: &[u8]);
    /// The next IPv4 packet that came for one of the guest's ports.
    fn receive(&mut self) -> Option<Vec<u8>>;
}

#[derive(Default)]
pub struct Nic {
    features: u32,
    pages: [u32; 2],
    /// The next entry of each available ring.
    seen: [u16; 2],
    select: u16,
    status: u8,
    interrupt: u8,
    send: bool,
    waiting: VecDeque<Vec<u8>>,
    nat: Nat,
}

impl Nic {
    /// The level of the interrupt line.
    pub fn line(&self) -> bool {
        self.interrupt != 0
    }

    /// `IN` from the device's ports.
    pub fn read(&mut self, offset: u16, bytes: u8) -> u32 {
        let queue = self.select < 2;
        match offset {
            0 => F_MAC,
            4 => self.features,
            8 if queue => self.pages[usize::from(self.select)],
            12 if queue => u32::from(QUEUE),
            14 => u32::from(self.select),
            18 => u32::from(self.status),
            19 => u32::from(core::mem::take(&mut self.interrupt)),
            20..26 => {
                let mut value = [0; 4];
                for (i, b) in value.iter_mut().enumerate().take(usize::from(bytes)) {
                    *b = GUEST_MAC.get(usize::from(offset - 20) + i).copied().unwrap_or(0);
                }
                u32::from_le_bytes(value)
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u16, value: u32) {
        match offset {
            4 => self.features = value & F_MAC,
            8 if self.select < 2 => {
                let queue = usize::from(self.select);
                (self.pages[queue], self.seen[queue]) = (value, 0);
            }
            14 => self.select = value as u16,
            16 if value as u16 == 1 => self.send = true,
            18 if value as u8 == 0 => {
                let nat = core::mem::take(&mut self.nat);
                *self = Nic { nat, ..Nic::default() };
            }
            18 => self.status = value as u8,
            _ => {}
        }
    }

    fn queue_frame(&mut self, frame: Vec<u8>) {
        if self.waiting.len() < WAITING && frame.len() <= FRAME_MAX {
            self.waiting.push_back(frame);
        }
    }

    /// Takes what the guest sends and what came for it, and fills its receive buffers.
    pub fn serve(&mut self, ram: Mem, link: &mut dyn Link) {
        if self.send {
            self.send = self.transmit(ram, link);
        }
        for _ in 0..BUDGET {
            let Some(packet) = link.receive() else { break };
            if let Some(frame) = self.nat.inbound(&packet) {
                self.queue_frame(frame);
            }
        }
        self.deliver(ram);
    }

    /// Sends frames of the guest; true if some are left.
    fn transmit(&mut self, ram: Mem, link: &mut dyn Link) -> bool {
        let Some(rings) = Rings::at(ram, self.pages[1]) else { return false };
        let mut chain: Chain = [Segment::default(); QUEUE as usize];
        for _ in 0..BUDGET {
            let waiting = rings.waiting(ram, self.seen[1]);
            if waiting == 0 || waiting > QUEUE {
                return false;
            }
            let head = rings.head(ram, self.seen[1]);
            self.seen[1] = self.seen[1].wrapping_add(1);
            let mut data = Vec::new();
            if let Some(count) = rings.chain(ram, head, &mut chain) {
                for s in chain[..count].iter().filter(|s| !s.write) {
                    let take = s.length.min((HEADER + FRAME_MAX + 1).saturating_sub(data.len()));
                    let from = data.len();
                    data.resize(from + take, 0);
                    ram.read(s.at, &mut data[from..]);
                }
            }
            if (HEADER..=HEADER + FRAME_MAX).contains(&data.len())
                && let Some((host, dns)) = link.host()
            {
                match self.nat.outbound(&data[HEADER..], host, dns) {
                    Out::Reply(frame) => self.queue_frame(frame),
                    Out::Send(packet) => link.send(&packet),
                    Out::Nothing => {}
                }
            }
            rings.done(ram, head, 0);
            self.interrupt |= 1;
        }
        true
    }

    fn deliver(&mut self, ram: Mem) {
        let Some(rings) = Rings::at(ram, self.pages[0]) else { return };
        let mut chain: Chain = [Segment::default(); QUEUE as usize];
        for _ in 0..BUDGET {
            let waiting = rings.waiting(ram, self.seen[0]);
            if self.waiting.is_empty() || waiting == 0 || waiting > QUEUE {
                return;
            }
            let Some(frame) = self.waiting.pop_front() else { return };
            let head = rings.head(ram, self.seen[0]);
            self.seen[0] = self.seen[0].wrapping_add(1);
            let mut data = alloc::vec![0u8; HEADER];
            data.extend_from_slice(&frame);
            let mut written = 0;
            if let Some(count) = rings.chain(ram, head, &mut chain) {
                for s in chain[..count].iter().filter(|s| s.write) {
                    let n = s.length.min(data.len() - written);
                    put(ram, s.at, &data[written..written + n]);
                    written += n;
                }
            }
            // a buffer too small for the frame gets nothing of it
            let written = if written == data.len() { written } else { 0 };
            rings.done(ram, head, written);
            self.interrupt |= 1;
        }
    }
}
