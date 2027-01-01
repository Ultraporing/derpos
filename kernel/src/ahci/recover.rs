//! Error recovery, after the AHCI specification (6.2, 10.4.2) and Linux: the command engine is stopped, the link is
//! reset (COMRESET), the drive is checked to be the same one and the command is tried again. A drive that cannot be
//! brought back, or that keeps not answering, is given up; no DMA is left running into a caller's buffer either way.

use super::port::*;
use crate::{cpu, println};
use core::sync::atomic::Ordering;

/// Attempts at one command after the first one failed.
const RETRIES: u32 = 3;
/// Timeouts in a row after which the drive is given up: each one costs the callers half a minute.
const MAX_TIMEOUTS: u32 = 3;
/// A drive may take this long after a reset until it is no longer busy.
const READY_SECONDS: u64 = 10;

impl Port {
    /// One command alone until it succeeds or the attempts are used up.
    pub fn retry(&mut self, command: Command, write: bool) -> bool {
        for _ in 0..RETRIES {
            if self.dead {
                return false;
            }
            let outcome = self.attempt(&[command], write, false);
            if outcome == Outcome::Done {
                self.strikes = 0;
                return true;
            }
            self.recover(outcome, command);
            if outcome == Outcome::Error && command.command == FLUSH_CACHE_EXT {
                return false;
            }
        }
        println!("ahci: command {:x} at LBA {} failed for good", command.command, command.lba);
        false
    }

    /// After a failed attempt: a port reset, or the end of the drive.
    pub fn recover(&mut self, outcome: Outcome, command: Command) {
        let what = match outcome {
            Outcome::Timeout => {
                self.strikes += 1;
                "timed out"
            }
            _ => "failed",
        };
        println!("ahci: command {:x} {what} at LBA {}, resetting the port", command.command, command.lba);
        if !self.reset() || self.strikes >= MAX_TIMEOUTS {
            self.give_up();
        }
    }

    /// Stops the command engine and resets the link; true when the same drive takes commands again.
    fn reset(&mut self) -> bool {
        let regs = self.regs;
        regs.write(CMD, regs.read(CMD) & !1);
        // an engine that does not stop may still be stopped by the reset
        regs.wait_clear(CMD, 0x8000, 1);
        // FIS receive stays on: the drive sends its signature and status after the reset
        let control = regs.read(SCTL) & !0xF;
        regs.write(SCTL, control | 1);
        pause(2);
        regs.write(SCTL, control);
        let link = cpu::Deadline::after_ms(1000);
        while regs.read(SSTS) & 0xF != 3 {
            if link.expired() {
                return false;
            }
            core::hint::spin_loop();
        }
        regs.write(SERR, u32::MAX);
        if !regs.wait_clear(TFD, 0x88, READY_SECONDS) || regs.read(CMD) & 0x8000 != 0 {
            return false;
        }
        regs.write(IS, u32::MAX);
        if let Some((hba, n)) = self.irq {
            hba.pending[n].store(0, Ordering::Release);
        }
        regs.write(CMD, regs.read(CMD) | 1);
        self.same_drive()
    }

    fn same_drive(&mut self) -> bool {
        let Some((serial, sectors)) = self.identity else { return true };
        let identify = Command { command: IDENTIFY, buffer: self.ident.phys(), bytes: 512, ..Default::default() };
        if self.attempt(&[identify], false, false) != Outcome::Done {
            return false;
        }
        let id = self.ident.bytes();
        id[20..40] == serial && id[200..208] == sectors.to_le_bytes()
    }

    /// Stops the port's command engine, so nothing still queued can reach memory that its owner gives back; if the
    /// controller does not stop, its bus mastering is switched off (that ends the DMA of all of its ports).
    fn give_up(&mut self) {
        self.dead = true;
        self.regs.write(CMD, self.regs.read(CMD) & !1);
        if !self.regs.wait_clear(CMD, 0x8000, 1) {
            let pci = self.function.read(0x04) & 0xFFFF;
            self.function.write(0x04, pci & !0x4);
        }
        println!("ahci: drive disabled");
    }
}

fn pause(ms: u64) {
    let end = cpu::Deadline::after_ms(ms);
    while !end.expired() {
        core::hint::spin_loop();
    }
}
