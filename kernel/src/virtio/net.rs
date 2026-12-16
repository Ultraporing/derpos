//! A driver for virtio network cards (QEMU's `virtio-net-pci`). One receive and one transmit queue, one buffer per
//! descriptor. Received frames raise MSI-X entry 0 where the card has MSI-X; sending waits for the card briefly
//! by looking (it takes a frame within microseconds), without an interrupt.

use super::{NO_VECTOR, Queue, Transport, read8, read16};
use crate::irq::Claim;
use crate::{cpu, pci};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The receive queue's used ring, and the used index the interrupt handler saw last (for the one card in use).
static RX_USED: AtomicUsize = AtomicUsize::new(0);
static RX_SEEN: AtomicUsize = AtomicUsize::new(0);

/// MSI-X handler: claims the message only if the card handed back buffers since the last one. Nothing else the
/// card wrote is used here.
fn received(_: u64) -> Claim {
    let used = RX_USED.load(Ordering::Acquire);
    if used == 0 {
        return Claim::NotMine;
    }
    // SAFETY: the used ring stays allocated for good once the card runs
    let index = unsafe { read16(used + 2) } as usize;
    if RX_SEEN.swap(index, Ordering::AcqRel) == index {
        return Claim::NotMine;
    }
    crate::net::arrived()
}

const QUEUE: usize = 32;
const BUFFER: usize = 2048;
const HEADER: usize = 12; // virtio_net_hdr with num_buffers, all zero for us
const FEATURE_MAC: u32 = 1 << 5;

pub struct Net {
    pub mac: [u8; 6],
    receive: Queue,
    transmit: Queue,
}

impl Net {
    /// Is this PCI function a virtio network card?
    pub fn matches(f: pci::Function) -> bool {
        matches!(f.read(0), 0x1000_1AF4 | 0x1041_1AF4)
    }

    pub fn start(f: pci::Function) -> Option<Net> {
        let t = Transport::find(f)?;
        t.begin(FEATURE_MAC)?;
        // queues name MSI-X entries only; plain MSI would not reach them
        let message = f.capability(0x11).is_some() && f.message_interrupt("virtio-net", received, 0).is_some();
        t.no_config_vector();
        let (mut receive, signals) = Queue::with_vector(&t, 0, QUEUE, BUFFER, if message { 0 } else { NO_VECTOR })?;
        let transmit = Queue::new(&t, 1, QUEUE, BUFFER)?;
        for slot in 0..receive.size {
            receive.descriptor(slot, BUFFER, true, None);
            receive.push(slot);
        }
        t.ready();
        receive.notify();
        let mut mac = [0u8; 6];
        for (i, byte) in mac.iter_mut().enumerate() {
            *byte = unsafe { read8(t.device + i) };
        }
        if mac == [0; 6] {
            return None;
        }
        // the card in use from now on (the rings stay allocated with it)
        RX_SEEN.store(0, Ordering::Relaxed);
        RX_USED.store(receive.used_ring(), Ordering::Release);
        crate::net::set_interrupt(signals);
        Some(Net { mac, receive, transmit })
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUFFER - HEADER {
            return false;
        }
        let slot = self.transmit.next_available as usize % self.transmit.size;
        unsafe {
            let buffer = self.transmit.buffer(slot);
            core::ptr::write_bytes(buffer, 0, HEADER);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer.add(HEADER), frame.len());
        }
        self.transmit.descriptor(slot, HEADER + frame.len(), false, None);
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
        // a loop, not a call of itself: a card that hands back nothing but empty buffers must not grow the stack
        for _ in 0..QUEUE {
            let (id, length) = self.receive.pop()?;
            let slot = id % self.receive.size;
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
            self.receive.descriptor(slot, BUFFER, true, None);
            self.receive.push(slot);
            self.receive.notify();
            if frame.is_some() {
                return frame;
            }
        }
        None
    }
}
