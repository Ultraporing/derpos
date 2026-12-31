//! Bulk-Only Transport: one command at a time, a command block wrapper out, the data, a status block in.

use super::Reply;
use crate::block::Result;
use crate::dma::Dma;
use crate::usb::xhci::{Controller, Error, Interface};
use alloc::vec::Vec;

pub struct Bulk {
    input: u8,
    output: u8,
    interface: u8,
    tag: u32,
    /// Commands are padded to 12 bytes (UFI, ATAPI).
    padded: bool,
}

/// The first bulk-only interface and its two pipes.
pub fn find(interfaces: Vec<Interface>) -> Option<(Interface, Bulk)> {
    let interface = interfaces
        .into_iter()
        .find(|i| i.class[0] == 8 && matches!(i.class[1], 2 | 4 | 5 | 6) && i.class[2] == 0x50)?;
    let (input, _) = interface.endpoint(2, true)?;
    let (output, _) = interface.endpoint(2, false)?;
    let bulk = Bulk { input, output, interface: interface.number, tag: 0, padded: interface.class[1] != 6 };
    Some((interface, bulk))
}

impl Bulk {
    fn reset_recovery(&self, c: &mut Controller, device: usize) {
        let _ = c.control(device, 0x21, 0xFF, 0, self.interface as u16, &mut []);
        let _ = c.control(device, 0x02, 1, 0, self.input as u16, &mut []);
        let _ = c.control(device, 0x02, 1, 0, self.output as u16, &mut []);
    }

    /// One command. `io` holds the command block at 0 and the status block at 512.
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        c: &mut Controller,
        device: usize,
        io: &mut Dma,
        command: &[u8],
        data: u64,
        length: usize,
        read: bool,
    ) -> Result<Reply> {
        self.tag = self.tag.wrapping_add(1);
        let cbw = &mut io.bytes()[..31];
        cbw.fill(0);
        cbw[..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(&self.tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        cbw[12] = if read { 0x80 } else { 0 };
        cbw[14] = if self.padded { 12 } else { command.len() as u8 };
        cbw[15..15 + command.len()].copy_from_slice(command);
        let address = io.phys();
        if c.transfer(device, self.output, address, 31, 5000) != Ok(31) {
            self.reset_recovery(c, device);
            return Err("I/O error");
        }
        let mut moved = 0;
        if length > 0 {
            let endpoint = if read { self.input } else { self.output };
            // a stall is answered by the status block
            match c.transfer(device, endpoint, data, length as u32, 20_000) {
                Ok(n) => moved = n,
                Err(Error::Stalled) => {}
                Err(Error::Failed) => {
                    self.reset_recovery(c, device);
                    return Err("I/O error");
                }
            }
        }
        let mut r = c.transfer(device, self.input, address + 512, 13, 5000);
        if r == Err(Error::Stalled) {
            r = c.transfer(device, self.input, address + 512, 13, 5000);
        }
        let tag = self.tag.to_le_bytes();
        let csw = &io.bytes()[512..525];
        // the residue is what the stick did not transfer: more than was asked for is not possible
        let residue = u32::from_le_bytes([csw[8], csw[9], csw[10], csw[11]]) as usize;
        if r != Ok(13) || &csw[..4] != b"USBS" || csw[4..8] != tag || csw[12] > 1 || residue > length {
            self.reset_recovery(c, device);
            return Err("I/O error");
        }
        let moved = moved_bytes(command.first().copied(), moved, length, residue);
        Ok(if csw[12] == 0 { Reply::Passed(moved) } else { Reply::Failed(None) })
    }
}

/// The bytes a command that passed counts as moved. The residue says how much the drive did not take or how much of a
/// reply means nothing (padding). Only a READ whose data all arrived is complete whatever it says: some sticks report
/// nonsense there. For a WRITE the residue is all that tells what reached the medium. (One larger than the transfer is
/// refused before.)
fn moved_bytes(operation: Option<u8>, moved: usize, length: usize, residue: usize) -> usize {
    let read = matches!(operation, Some(0x28 | 0x88));
    if read && moved == length { moved } else { moved.min(length.saturating_sub(residue)) }
}

pub fn selftest() -> bool {
    moved_bytes(Some(0x28), 4096, 4096, 512) == 4096
        && moved_bytes(Some(0x28), 512, 4096, 0) == 512
        && moved_bytes(Some(0x2A), 4096, 4096, 0) == 4096
        && moved_bytes(Some(0x2A), 4096, 4096, 512) == 3584
        && moved_bytes(Some(0x8A), 4096, 4096, 4096) == 0
        && moved_bytes(Some(0x25), 8, 8, 8) == 0
        && moved_bytes(Some(0x03), 18, 18, 10) == 8
}
