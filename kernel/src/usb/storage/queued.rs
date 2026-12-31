//! Several commands at once over UAS: the pieces of a batch of reads, or of one long write.

use super::transport::Transport;
use super::{Stick, uas};
use crate::block::Result;
use crate::usb::xhci::Controller;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

impl Stick {
    /// The number of the medium that is in the drive.
    pub(super) fn epoch(&self) -> u32 {
        self.shared.epoch.load(Ordering::SeqCst)
    }

    /// The transport may have seen that the medium changed where no caller gets the sense data (a batch that failed,
    /// the recovery after it).
    pub(super) fn absorb(&mut self) {
        if let Transport::Uas(u) = &mut self.transport {
            let (changed, lost) = (u.take_changed(), u.take_lost());
            if changed {
                self.pending = true;
                self.change();
            }
            self.lost |= lost; // after `change`, which forgets what was about the old medium
        }
    }

    /// Commands in flight at once; 1 without a queue.
    pub(super) fn depth(&self) -> usize {
        match &self.transport {
            Transport::Uas(u) => u.depth(),
            Transport::Bulk(_) => 1,
        }
    }

    /// Reads or writes the pieces `(lba, bytes)`, at most `depth` of them and `PIECE` bytes each, all in flight at
    /// once. `data(i, buffer)` fills the data of piece i before a write, and takes it after a read that worked.
    /// A piece that the device failed is tried once more by itself (`rw`); not after trouble with the medium, and not
    /// when the transport failed. After a change of the medium no piece counts, also one that reported good status.
    pub(super) fn queued(
        &mut self,
        c: &mut Controller,
        pieces: &[(u64, usize)],
        write: bool,
        mut data: impl FnMut(usize, &mut [u8]),
    ) -> Vec<Result<()>> {
        let block = self.block;
        let epoch = self.epoch();
        let mut answers = Vec::new();
        let mut broken = false;
        if !self.cooling.as_ref().is_some_and(|d| !d.expired()) {
            if let Transport::Uas(u) = &mut self.transport {
                let mut jobs = Vec::with_capacity(pieces.len());
                for (n, &(lba, bytes)) in pieces.iter().enumerate() {
                    if write {
                        data(n, &mut u.buffer(n).bytes()[..bytes]);
                    }
                    let (command, length) = Stick::rw_command(lba, bytes / block, write);
                    let mut cdb = [0; 16];
                    cdb[..length].copy_from_slice(&command[..length]);
                    jobs.push(uas::Job { cdb, data: u.buffer(n).phys(), length: bytes, read: !write });
                }
                let run = u.run(c, self.device, &jobs);
                self.strike(run.is_ok());
                self.absorb();
                match run {
                    Ok(a) => answers = a,
                    Err(_) => broken = true,
                }
            }
        }
        // the medium first: nothing may be repeated then, the command would reach another one
        if let Some(a) = answers.iter().find(|a| a.status == 2 && matches!(a.sense, [6, 0x28 | 0x29, _] | [2, 0x3A, _]))
        {
            self.sense = a.sense;
        } else {
            self.sense = [0; 3];
        }
        let trouble = self.medium_trouble(c) || self.epoch() != epoch;
        if trouble && self.pending {
            self.look(c);
        }
        let mut failed = false; // a write stops at its first piece that does not work
        let mut results = Vec::with_capacity(pieces.len());
        for (n, &(lba, bytes)) in pieces.iter().enumerate() {
            let done = answers.get(n).is_some_and(|a| a.status == 0 && a.got == bytes);
            results.push(if done && !trouble && self.epoch() == epoch {
                if let (false, Transport::Uas(u)) = (write, &mut self.transport) {
                    data(n, &mut u.buffer(n).bytes()[..bytes]);
                }
                Ok(())
            } else if trouble {
                Err("the medium was changed or taken out")
            } else if broken || (write && failed) {
                // not after a transport failure: a device that does not answer would cost its time-out for every piece
                Err("I/O error")
            } else if self.epoch() != epoch {
                Err("the medium was changed or taken out")
            } else {
                if write {
                    data(n, &mut self.bounce.bytes()[..bytes]);
                }
                let result = self.rw(c, lba, bytes / block, write);
                failed |= result.is_err();
                if result.is_ok() && !write {
                    data(n, &mut self.bounce.bytes()[..bytes]);
                }
                result
            });
        }
        results
    }
}
