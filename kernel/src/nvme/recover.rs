//! Error recovery, after the NVMe specification (controller level reset) and Linux: a command that failed is tried
//! again unless the controller says not to (Do Not Retry); a command without an answer, a fatal status or a nonsense
//! completion turns the controller off (that ends all of its DMA), on again with new queues, and the commands are
//! repeated. A controller that cannot be brought back, or keeps failing so, is given up.

use super::Controller;
use super::queue::{self, BATCH, Command, DEPTH, Fault};
use crate::block::Result;
use crate::cpu::delay_us;
use crate::println;

/// Attempts at one command.
const ATTEMPTS: u32 = 4;
/// Faults in a row after which the controller is given up: a timeout costs the callers half a minute.
const MAX_FAULTS: u32 = 3;
const FLUSH: u8 = 0;
const WRITE: u8 = 1;
/// The pause before a retry, doubled each time.
const BACKOFF_MS: u64 = 100;
/// How long a controller that is given up may take to stop, before its bus mastering is switched off anyway.
const STOP_MS: u64 = 1000;

impl Controller {
    /// One admin command, without retries (used to set the controller up).
    pub(super) fn admin(&mut self, c: Command) -> Result<()> {
        if self.dead {
            return Err("I/O error");
        }
        match queue::submit(&mut self.admin, self.bells, &[c]) {
            Ok(done) if done.failed == 0 => Ok(()),
            Ok(_) => Err("I/O error"),
            Err(_) => {
                self.give_up();
                Err("I/O error")
            }
        }
    }

    /// Runs up to `BATCH` I/O commands at once; Err when any of them failed for good.
    pub(super) fn run(&mut self, commands: &[Command]) -> Result<()> {
        match self.run_each(commands)? {
            0 => Ok(()),
            _ => Err("I/O error"),
        }
    }

    /// Like `run`, but says which commands failed: bit `i` of the answer stands for `commands[i]`. Err only when the
    /// controller was given up (then none of the commands can still be running).
    pub(super) fn run_each(&mut self, commands: &[Command]) -> Result<u32> {
        if self.dead {
            return Err("I/O error");
        }
        let mut pending = (1u32 << commands.len()) - 1;
        let mut failed = 0u32;
        for c in commands.iter().filter(|c| c.opcode == WRITE) {
            self.dirty |= 1 << (c.nsid % 32);
        }
        for attempt in 0..ATTEMPTS {
            if pending == 0 {
                break;
            }
            if attempt > 0 {
                delay_us((BACKOFF_MS << (attempt - 1)) * 1000);
            }
            let mut batch = [Command::default(); BATCH];
            let mut of = [0; BATCH]; // which command each entry of the batch is
            let mut n = 0;
            for (i, c) in commands.iter().enumerate().filter(|(i, _)| pending & 1 << i != 0) {
                (batch[n], of[n]) = (*c, i);
                n += 1;
            }
            match queue::submit(&mut self.io, self.bells, &batch[..n]) {
                Ok(done) => {
                    self.strikes = 0;
                    for (k, &i) in of[..n].iter().enumerate() {
                        if done.failed & 1 << k == 0 {
                            pending &= !(1 << i);
                            continue;
                        }
                        let lba = (batch[k].cdw11 as u64) << 32 | batch[k].cdw10 as u64;
                        println!("nvme: command {:x} failed at LBA {lba}", batch[k].opcode);
                        // A flush that was refused is not repeated: the data it could not write may be gone, and the
                        // next flush would succeed without it.
                        if done.retry & 1 << k == 0 || batch[k].opcode == FLUSH {
                            pending &= !(1 << i);
                            failed |= 1 << i;
                        }
                    }
                }
                Err(fault) => {
                    self.strikes += 1;
                    let what = match fault {
                        Fault::Timeout => "command timed out",
                        Fault::Nonsense => "completion for an unknown command",
                    };
                    println!("nvme: {what}, resetting the controller");
                    if self.strikes >= MAX_FAULTS || !self.reset() {
                        self.give_up();
                        return Err("I/O error");
                    }
                    // A flush that met a reset while writes were in the cache does not say they are safe.
                    for (i, c) in commands.iter().enumerate() {
                        if pending & 1 << i != 0 && c.opcode == FLUSH && self.dirty & 1 << (c.nsid % 32) != 0 {
                            pending &= !(1 << i);
                            failed |= 1 << i;
                        }
                    }
                }
            }
        }
        failed |= pending;
        for (i, c) in commands.iter().enumerate().filter(|(_, c)| c.opcode == FLUSH || c.opcode == WRITE) {
            if failed & 1 << i != 0 {
                self.losses += 1;
            }
            if c.opcode == FLUSH {
                self.dirty &= !(1 << (c.nsid % 32));
            }
        }
        Ok(failed)
    }

    /// Turns the controller on with the admin queues (it must be off).
    pub(super) fn enable(&mut self) -> bool {
        self.write32(0x24, ((DEPTH - 1) << 16 | (DEPTH - 1)) as u32);
        self.write64(0x28, self.admin.submit_addr());
        self.write64(0x30, self.admin.complete_addr());
        self.write32(0x14, 4 << 20 | 6 << 16 | 1);
        self.wait_ready(1, self.ready_ms)
    }

    pub(super) fn create_io_queues(&mut self) -> Result<()> {
        let (cq, sq, size) = (self.io.complete_addr(), self.io.submit_addr(), ((DEPTH - 1) << 16 | 1) as u32);
        let msi = self.bells.msi as u32;
        self.admin(Command { opcode: 5, prp1: cq, cdw10: size, cdw11: 1 | msi << 1, ..Default::default() })?;
        self.admin(Command { opcode: 1, prp1: sq, cdw10: size, cdw11: 1 << 16 | 1, ..Default::default() })
    }

    /// CC.EN = 0 resets the controller: its queues are gone and it does no more DMA once it says it is not ready.
    fn disable(&mut self) -> bool {
        self.write32(0x14, self.read32(0x14) & !1);
        self.wait_ready(0, self.ready_ms)
    }

    fn reset(&mut self) -> bool {
        if !self.disable() {
            return false;
        }
        self.admin.clear();
        self.io.clear();
        self.enable() && self.create_io_queues().is_ok()
    }

    /// The end of the controller: a command that is still out could otherwise write into a buffer that its caller has
    /// given back by then.
    fn give_up(&mut self) {
        if self.dead {
            return;
        }
        self.dead = true;
        self.losses += 1;
        self.write32(0x14, self.read32(0x14) & !1);
        self.wait_ready(0, STOP_MS);
        // no more DMA even if the controller ignored the reset (only the command half; the status half is
        // write-1-clear)
        let command = self.bells.function.read(0x04) & 0xFFFF;
        self.bells.function.write(0x04, command & !0x4);
        println!("nvme: controller disabled");
    }
}
