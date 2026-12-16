//! Several commands at once over UAS: the pieces of a batch of reads, or of one long write.

use super::transport::Transport;
use super::{Stick, uas};
use crate::block::Result;
use crate::usb::xhci::Controller;
use alloc::vec::Vec;

impl Stick {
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
    /// when the transport failed.
    pub(super) fn queued(
        &mut self,
        c: &mut Controller,
        pieces: &[(u64, usize)],
        write: bool,
        mut data: impl FnMut(usize, &mut [u8]),
    ) -> Vec<Result<()>> {
        let block = self.block;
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
                    jobs.push(uas::Job { cdb, data: u.buffer(n).addr(), length: bytes, read: !write });
                }
                let run = u.run(c, self.device, &jobs);
                self.strike(run.is_ok());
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
        let trouble = self.medium_trouble(c);
        let mut results = Vec::with_capacity(pieces.len());
        for (n, &(lba, bytes)) in pieces.iter().enumerate() {
            let done = answers.get(n).is_some_and(|a| a.status == 0 && a.got == bytes);
            results.push(if done {
                if let (false, Transport::Uas(u)) = (write, &mut self.transport) {
                    data(n, &mut u.buffer(n).bytes()[..bytes]);
                }
                Ok(())
            } else if trouble {
                Err("the medium was changed or taken out")
            } else if broken {
                // not after a transport failure: a device that does not answer would cost its time-out for every piece
                Err("I/O error")
            } else {
                if write {
                    data(n, &mut self.bounce.bytes()[..bytes]);
                }
                let result = self.rw(c, lba, bytes / block, write);
                if result.is_ok() && !write {
                    data(n, &mut self.bounce.bytes()[..bytes]);
                }
                result
            });
        }
        results
    }
}
