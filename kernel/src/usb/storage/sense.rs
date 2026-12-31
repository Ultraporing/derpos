//! What a drive says about a command that failed: REQUEST SENSE (Bulk-Only; UAS sends it along) and SYNCHRONIZE
//! CACHE, whose failure means lost data unless the drive has no cache at all. All of it is the device's word.

use super::{Disk, Reply, Stick, USB};
use crate::block::Result;
use crate::cpu::delay_us;
use crate::usb::xhci::Controller;

/// Sense key, code and qualifier when nothing usable came back.
const UNKNOWN: [u8; 3] = [0xFF, 0, 0];

/// Sense data in fixed or descriptor format, of which `got` bytes arrived, and whether it is about an earlier
/// command (a deferred error). A short reply or another format says nothing.
fn parse(reply: &[u8; 18], got: usize) -> ([u8; 3], bool) {
    let sense = match reply[0] & 0x7F {
        0x70 | 0x71 if got >= 14 => [reply[2] & 0x0F, reply[12], reply[13]],
        0x72 | 0x73 if got >= 4 => [reply[1] & 0x0F, reply[2], reply[3]],
        _ => return (UNKNOWN, false),
    };
    (sense, reply[0] & 1 != 0)
}

/// A deferred error that says data was not written: the drive had reported success for it.
pub(super) fn loses_data(sense: [u8; 3]) -> bool {
    !matches!(sense[0], 0 | 1 | 6 | 0xFF) // nothing, recovered, attention, unreadable
}

/// What a failed SYNCHRONIZE CACHE calls for.
#[derive(PartialEq)]
enum Verdict {
    /// The data is on the medium, or the drive has no cache to write back (ILLEGAL REQUEST).
    Done,
    /// An attention or a failure without a reason: ask again.
    Again,
    /// The drive is getting ready.
    Wait,
    Failed,
}

fn verdict(sense: [u8; 3]) -> Verdict {
    match sense {
        [1 | 5, ..] => Verdict::Done,           // RECOVERED ERROR, ILLEGAL REQUEST
        [6, 0x28 | 0x29, _] => Verdict::Failed, // another medium, or a reset: the cache is gone
        [0 | 6 | 0xFF, ..] => Verdict::Again,
        [2, 0x04, 0x01 | 0x07 | 0x08] => Verdict::Wait,
        _ => Verdict::Failed,
    }
}

impl Stick {
    /// REQUEST SENSE after a command that failed. The buffer is cleared first: what an earlier error left there
    /// would drop a mounted volume ("medium changed") for nothing.
    pub(super) fn request_sense(&mut self, c: &mut Controller) -> [u8; 3] {
        let data = self.io.phys() + 2048;
        self.io.bytes()[2048..2066].fill(0);
        let Ok(Reply::Passed(got)) = self.command(c, &[0x03, 0, 0, 0, 18, 0], data, 18, true) else { return UNKNOWN };
        let Ok(reply) = self.io.bytes()[2048..2066].try_into() else { return UNKNOWN };
        let (sense, deferred) = parse(reply, got);
        // the command that gets it may well be a read, or succeed when it is repeated: kept for a write or flush
        self.lost |= deferred && loses_data(sense);
        sense
    }

    /// Fails once after the drive reported that data it had accepted was not written.
    fn report_lost(&mut self) -> Result<()> {
        if !core::mem::take(&mut self.lost) {
            return Ok(());
        }
        crate::println!("usb-storage: the drive reports that written data was lost");
        Err("I/O error")
    }

    /// SYNCHRONIZE CACHE(10): success only if the data is on the medium, or the drive has no cache to speak of.
    fn synchronize(&mut self, c: &mut Controller) -> Result<()> {
        let (mut again, mut waits) = (3, 20);
        while !self.scsi(c, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false)? {
            match verdict(self.sense) {
                Verdict::Done => break,
                Verdict::Again if again > 0 => again -= 1,
                Verdict::Wait if waits > 0 => {
                    waits -= 1;
                    delay_us(100_000);
                }
                _ => {
                    // a new medium announced here would be missed by the next command
                    if self.medium_trouble(c) {
                        return Err("the medium was changed");
                    }
                    crate::println!("usb-storage: writing the drive's cache back failed");
                    return Err("I/O error");
                }
            }
        }
        self.report_lost()
    }
}

impl Disk {
    /// After a write that worked: did the drive report meanwhile that data was lost?
    pub(super) fn written(&self) -> Result<()> {
        self.stick.lock().report_lost()
    }

    pub(super) fn synchronize_cache(&self) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let mut stick = self.stick.lock();
        let mut usb = USB.lock();
        let controller = stick.controller;
        stick.synchronize(&mut usb.controllers[controller])
    }

    /// Writes the drive's cache back, allows removal and opens the tray. Nothing is ejected if the first fails.
    pub(super) fn eject_medium(&self) -> Result<()> {
        if self.gone() {
            return Err("the USB device was removed");
        }
        let mut stick = self.stick.lock();
        let mut usb = USB.lock();
        let c = &mut usb.controllers[stick.controller];
        if !stick.absent {
            stick.synchronize(c)?;
        }
        let _ = stick.scsi(c, &[0x1E, 0, 0, 0, 0, 0], 0, 0, false);
        // START STOP UNIT: LoEj
        if stick.scsi(c, &[0x1B, 0, 0, 0, 0x02, 0], 0, 0, false) != Ok(true) {
            return Err("the drive cannot eject this medium");
        }
        stick.gone();
        Ok(())
    }
}

pub fn selftest() -> bool {
    let mut reply = [0u8; 18];
    (reply[0], reply[2], reply[12], reply[13]) = (0x70, 0x06, 0x28, 1);
    let mut late = reply;
    (late[0], late[2], late[12]) = (0x71, 0x03, 0x0C);
    parse(&reply, 18) == ([6, 0x28, 1], false)
        && parse(&late, 18) == ([3, 0x0C, 1], true)
        && parse(&[0x73; 18], 18).1
        && parse(&reply, 13) == (UNKNOWN, false)
        && parse(&[0; 18], 18) == (UNKNOWN, false)
        && loses_data([3, 0x0C, 0])
        && !loses_data([6, 0x29, 0])
        && verdict([5, 0x20, 0]) == Verdict::Done
        && verdict([6, 0x29, 0]) == Verdict::Failed
        && verdict([6, 0x2A, 1]) == Verdict::Again
        && verdict([0, 0, 0]) == Verdict::Again
        && verdict([2, 0x04, 0x01]) == Verdict::Wait
        && verdict([6, 0x28, 0]) == Verdict::Failed
        && verdict([3, 0x0C, 0]) == Verdict::Failed
}
