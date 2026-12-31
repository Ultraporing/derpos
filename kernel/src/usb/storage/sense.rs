//! What a drive says about a command that failed: REQUEST SENSE (Bulk-Only; UAS sends it along) and SYNCHRONIZE
//! CACHE, whose rejection means lost data unless the drive has no cache at all. All of it is the device's word.

use super::Reply;
use super::{Stick, USB};
use crate::block::Result;
use crate::usb::xhci::Controller;

/// Sense key, code and qualifier when nothing usable came back.
const UNKNOWN: [u8; 3] = [0xFF, 0, 0];

/// Fixed format sense data of which `got` bytes arrived. A short reply or another format says nothing.
fn parse(reply: &[u8; 18], got: usize) -> [u8; 3] {
    if got >= 14 && matches!(reply[0] & 0x7F, 0x70 | 0x71) { [reply[2] & 0x0F, reply[12], reply[13]] } else { UNKNOWN }
}

/// ILLEGAL REQUEST: the drive does not know the command, so it has no cache to write back.
fn no_cache(sense: [u8; 3]) -> bool {
    sense[0] == 5
}

impl Stick {
    /// REQUEST SENSE after a command that failed. The buffer is cleared first: what an earlier error left there
    /// would drop a mounted volume ("medium changed") for nothing.
    pub(super) fn request_sense(&mut self, c: &mut Controller) -> [u8; 3] {
        let data = self.io.phys() + 2048;
        self.io.bytes()[2048..2066].fill(0);
        let Ok(Reply::Passed(got)) = self.command(c, &[0x03, 0, 0, 0, 18, 0], data, 18, true) else { return UNKNOWN };
        self.io.bytes()[2048..2066].try_into().map_or(UNKNOWN, |reply| parse(reply, got))
    }

    /// SYNCHRONIZE CACHE(10): success only if the data is on the medium, or the drive has no cache to speak of.
    fn synchronize(&mut self, c: &mut Controller) -> Result<()> {
        if self.scsi(c, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false)? {
            return Ok(());
        }
        // a new medium or a reset announced here would be missed by the next command
        if self.medium_trouble(c) {
            return Err("the medium was changed");
        }
        if no_cache(self.sense) {
            return Ok(());
        }
        crate::println!("usb-storage: writing the drive's cache back failed");
        Err("I/O error")
    }
}

impl super::Disk {
    pub(super) fn synchronize_cache(&self) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let mut stick = self.stick.lock();
        let mut usb = USB.lock();
        let controller = stick.controller;
        stick.synchronize(&mut usb.controllers[controller])
    }
}

pub fn selftest() -> bool {
    let mut reply = [0u8; 18];
    (reply[0], reply[2], reply[12], reply[13]) = (0x70, 0x06, 0x28, 1);
    parse(&reply, 18) == [6, 0x28, 1]
        && parse(&reply, 13) == UNKNOWN
        && parse(&[0; 18], 18) == UNKNOWN
        && no_cache([5, 0x20, 0])
        && !no_cache([3, 0x0C, 0])
        && !no_cache(UNKNOWN)
}
