//! A driver for virtio network cards (QEMU's `virtio-net-pci`). Polled. One receive and one transmit queue, one
//! buffer per descriptor.

use super::{Queue, Transport, read8};
use crate::{cpu, pci};
use alloc::vec::Vec;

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
        let mut receive = Queue::new(&t, 0, QUEUE, BUFFER)?;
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
        (mac != [0; 6]).then_some(Net { mac, receive, transmit })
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
        frame.or_else(|| self.receive())
    }
}
