//! USB Attached SCSI (UAS): a command pipe, a status pipe and two data pipes, several commands in flight. On
//! SuperSpeed every command has a stream of its own on the status and data pipes (the stream number is its tag); on
//! high speed there are no streams and the device says on the status pipe when it wants the data of which command.
//! Everything the device sends is checked; after any violation or time-out the pipes are stopped before anything
//! else happens (no DMA into a buffer that is used again) and the logical unit is reset, or the device given up.

use super::Reply;
use crate::block::Result;
use crate::cpu::Deadline;
use crate::dma::Dma;
use crate::println;
use crate::usb::xhci::{self, Controller, Error, Interface};
use alloc::vec::Vec;

mod iu;
mod run;

pub const PIECE: usize = 65536;
const DEPTH: usize = 8;
/// The IU buffers: command IUs at 0, the task management IU at 512, a status IU per command from 4096 on.
const TASK_AT: usize = 512;
const STATUS_AT: usize = 4096;
const STATUS_LEN: usize = 1024;

/// One command of a batch: `data` is the DMA address of `length` bytes (none: 0).
pub struct Job {
    pub cdb: [u8; 16],
    pub data: u64,
    pub length: usize,
    pub read: bool,
}

/// What the device answered: SCSI status (0 good), sense key, code and qualifier, and the bytes moved.
#[derive(Clone, Copy)]
pub struct Answer {
    pub status: u8,
    pub sense: [u8; 3],
    pub got: usize,
}

pub struct Uas {
    interface: Interface,
    alt: u8,
    command: u8,
    status: u8,
    input: u8,
    output: u8,
    /// log2 of the stream context arrays; 0 on high speed.
    streams: u8,
    depth: usize,
    /// The next tag without streams: it goes on counting, so that a late answer is not taken for a new one.
    tag: u16,
    /// Batches in a row that failed in the transport.
    failures: u8,
    /// Still being tried out: a failure means Bulk-Only, not a reset.
    probing: bool,
    /// A command reported that the medium may have changed (`take_changed`).
    changed: bool,
    /// A command brought a deferred error: data reported as written was lost (`take_lost`).
    lost: bool,
    io: Dma,
    buffers: Vec<Dma>,
}

/// The interface's four pipes in the order command, status, data in, data out, if each is there exactly once with the
/// right direction and packet size.
fn pipes(interface: &Interface, packet: u16) -> Option<[usize; 4]> {
    let mut found = [None; 4];
    for (n, e) in interface.endpoints.iter().enumerate() {
        let Some(i) = (e.pipe as usize).checked_sub(1).filter(|&i| i < 4) else { continue };
        let input = i == 1 || i == 2;
        if found[i].is_some() || e.attributes & 3 != 2 || (e.address >> 7 != 0) != input || e.packet != packet {
            return None;
        }
        found[i] = Some(n);
    }
    let found = [found[0]?, found[1]?, found[2]?, found[3]?];
    // four different endpoints, none of them the control pipe
    let number = |n: usize| interface.endpoints[n].address;
    // by direction and number: the reserved bits do not make another endpoint
    let distinct = (0..4).all(|a| (0..a).all(|b| number(found[a]) & 0x8F != number(found[b]) & 0x8F));
    (distinct && found.iter().all(|&n| number(n) & 15 != 0)).then_some(found)
}

impl Uas {
    /// The UAS setting of a device, if it has one that this controller can drive.
    pub fn find(c: &Controller, device: usize) -> Option<Uas> {
        let speed = c.speed(device);
        if speed < 3 {
            return None;
        }
        let config = &c.devices[device].config;
        let (alt, mut interface) = (0..8).find_map(|alt| {
            xhci::interfaces_with_alt(config, alt).into_iter().find(|i| i.class == [8, 6, 0x62]).map(|i| (alt, i))
        })?;
        let [command, status, input, output] = pipes(&interface, if speed == 3 { 512 } else { 1024 })?;
        let mut streams = 0;
        if speed >= 4 {
            let offered = [status, input, output].map(|n| interface.endpoints[n].max_streams);
            streams = offered.into_iter().fold(c.stream_limit().min(4), u8::min);
            if streams < 2 {
                println!("usb-storage: UAS needs streams, which the device or the controller does not have");
                return None;
            }
            for n in [status, input, output] {
                interface.endpoints[n].use_streams = streams;
            }
        }
        // streams 1 to depth are the commands', the one after them is kept for the reset
        let depth = if streams == 0 { DEPTH } else { DEPTH.min((1 << streams) - 2) };
        let address = |n: usize| interface.endpoints[n].address;
        let (command, status, input, output) = (address(command), address(status), address(input), address(output));
        let io = Dma::aligned(STATUS_AT + DEPTH * STATUS_LEN, 16384)?;
        let buffers = (0..depth).map(|_| Dma::aligned(PIECE, PIECE)).collect::<Option<Vec<_>>>()?;
        Some(Uas {
            interface,
            alt,
            command,
            status,
            input,
            output,
            streams,
            depth,
            tag: 1,
            failures: 0,
            probing: true,
            changed: false,
            lost: false,
            io,
            buffers,
        })
    }

    /// Configures the pipes and selects the setting. After a failure the pipes are stopped, nothing is in flight.
    pub fn start(&mut self, c: &mut Controller, device: usize) -> Result<()> {
        c.configure(device, &self.interface).map_err(|_| "configuration failed")?;
        // a device with one setting may refuse SET_INTERFACE
        match c.control(device, 0x01, 11, self.alt as u16, self.interface.number as u16, &mut []) {
            Err(Error::Stalled) if self.alt == 0 => Ok(()),
            r => r.map(|_| ()).map_err(|_| "SET_INTERFACE failed"),
        }
    }

    /// Stops the pipes and goes back to setting 0, for Bulk-Only. The buffers may be freed afterwards.
    pub fn shutdown(self, c: &mut Controller, device: usize) {
        if !self.quiesce(c, device) {
            c.disable(device);
        } else if self.alt != 0 {
            let _ = c.control(device, 0x01, 11, 0, self.interface.number as u16, &mut []);
        }
    }

    /// The device answered: from now on a failure is recovered from.
    pub fn accept(&mut self) {
        self.probing = false;
    }

    /// Was UNIT ATTENTION "medium may have changed" among the answers since the last call?
    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    pub(super) fn note(&mut self, status: u8, sense: [u8; 3], deferred: bool) {
        self.changed |= status == 2 && sense[..2] == [6, 0x28];
        self.lost |= status == 2 && deferred && super::sense::loses_data(sense);
    }

    pub fn take_lost(&mut self) -> bool {
        core::mem::take(&mut self.lost)
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    pub fn high_speed(&self) -> bool {
        self.streams == 0
    }

    /// The data buffer of command `n` of a batch (`PIECE` bytes).
    pub fn buffer(&mut self, n: usize) -> &mut Dma {
        &mut self.buffers[n]
    }

    fn quiesce(&self, c: &mut Controller, device: usize) -> bool {
        let pipes = [self.command, self.status, self.input, self.output];
        pipes.into_iter().fold(true, |ok, p| c.halt(device, p) && ok)
    }

    /// One command, its data wherever the caller says (at most `PIECE`, not across 64 KiB).
    pub fn single(
        &mut self,
        c: &mut Controller,
        device: usize,
        command: &[u8],
        data: u64,
        length: usize,
        read: bool,
    ) -> Result<Reply> {
        let mut cdb = [0; 16];
        cdb.get_mut(..command.len()).ok_or("I/O error")?.copy_from_slice(command);
        let answer = self.run(c, device, &[Job { cdb, data, length, read }])?[0];
        Ok(match answer.status {
            0 => Reply::Passed(answer.got),
            2 => Reply::Failed(Some(answer.sense)),
            _ => Reply::Failed(Some([0xFF, 0, 0])), // BUSY, TASK SET FULL, ...: there is no sense data
        })
    }

    /// Runs up to `depth` commands at once. When it returns, nothing of them is in flight any more. An error means
    /// that the transport failed: none of the answers counts.
    pub fn run(&mut self, c: &mut Controller, device: usize, jobs: &[Job]) -> Result<Vec<Answer>> {
        let unfit = jobs.is_empty() || jobs.len() > self.depth || jobs.iter().any(|j| j.length > PIECE);
        // while it is tried out, one failure is enough: each further command would cost the time-out again
        if unfit || c.devices[device].dead || (self.probing && self.failures > 0) {
            return Err("I/O error");
        }
        match self.batch(c, device, jobs) {
            Ok(answers) => {
                self.failures = 0;
                Ok(answers)
            }
            Err(why) => {
                println!("usb-storage: UAS transfer failed: {why}");
                self.failures += 1;
                // a status unit may have arrived that nobody read: note it before the buffers are used again
                self.quiesce(c, device);
                self.note_arrived(if self.streams > 0 { jobs.len() } else { 1 });
                // twice in a row: recovering again would only cost the next time-out
                if self.probing {
                    // new rings, so that nothing stays queued that points into the buffers; `shutdown` follows
                    if !(self.quiesce(c, device) && self.start(c, device).is_ok()) {
                        c.disable(device);
                    }
                } else if self.failures >= 2 {
                    println!("usb-storage: the device failed again, disabled");
                    c.disable(device);
                } else {
                    self.recover(c, device);
                }
                Err("I/O error")
            }
        }
    }

    fn batch(&mut self, c: &mut Controller, device: usize, jobs: &[Job]) -> Result<Vec<Answer>> {
        if self.streams > 0 { self.run_streams(c, device, jobs) } else { self.run_plain(c, device, jobs) }
    }

    /// Stop everything, select the setting again (the device forgets halts), new rings, reset the logical unit.
    /// Where that does not work, the device is given up.
    fn recover(&mut self, c: &mut Controller, device: usize) {
        let steps = if self.quiesce(c, device) {
            self.start(c, device).and_then(|()| self.reset_unit(c, device)).and_then(|()| self.settle(c, device))
        } else {
            Err("a pipe does not stop")
        };
        if let Err(why) = steps {
            println!("usb-storage: the device does not recover ({why}), disabled");
            c.disable(device);
        }
    }

    /// Takes the UNIT ATTENTIONs that the reset left, with TEST UNIT READY. The one about the reset itself must not be
    /// read as a changed medium, which would drop the mounted volume; one that says so is noted (`take_changed`).
    fn settle(&mut self, c: &mut Controller, device: usize) -> Result<()> {
        for _ in 0..3 {
            let job = Job { cdb: [0; 16], data: 0, length: 0, read: false };
            let answer = self.batch(c, device, &[job])?[0];
            if answer.status != 2 || answer.sense[0] != 6 {
                break;
            }
        }
        Ok(())
    }

    /// LOGICAL UNIT RESET: the device drops the commands it still has.
    fn reset_unit(&mut self, c: &mut Controller, device: usize) -> Result<()> {
        // a tag that no abandoned command has
        let tag = if self.streams > 0 { self.depth as u16 + 1 } else { self.tags(1) };
        let stream = if self.streams > 0 { tag } else { 0 };
        let task = iu::task_reset(tag);
        self.io.bytes()[TASK_AT..TASK_AT + task.len()].copy_from_slice(&task);
        let address = self.io.phys();
        let end = Deadline::after_ms(10_000);
        // answers to the commands that were given up may still come first
        for n in 0..=2 * DEPTH {
            self.queue_status(c, device, 0, stream)?;
            if n == 0 {
                let list = [(address + TASK_AT as u64, task.len() as u32)];
                c.queue_list(device, self.command, 0, &list).map_err(|_| "queue")?;
            }
            let status = self.status;
            if !c.wait_pipes(device, 10_000, |c| !c.pipe_busy(device, status, stream)) || end.expired() {
                return Err("no answer to the reset");
            }
            let got = self.status_length(c, device, stream)?;
            match iu::parse(&self.io.bytes()[STATUS_AT..STATUS_AT + got]) {
                Some(iu::Iu::Response { tag: t, code }) if t == tag => {
                    self.commands_sent(c, device)?;
                    return if matches!(code, 0 | 8) { Ok(()) } else { Err("reset refused") };
                }
                _ => {}
            }
        }
        Err("no answer to the reset")
    }

    /// `count` tags that follow each other, never 0.
    fn tags(&mut self, count: u16) -> u16 {
        if self.tag == 0 || self.tag > 0xFF00 {
            self.tag = 1;
        }
        let first = self.tag;
        self.tag += count;
        first
    }

    /// Queues the status pipe (of `stream`) into the status buffer `slot`.
    fn queue_status(&mut self, c: &mut Controller, device: usize, slot: usize, stream: u16) -> Result<()> {
        let at = STATUS_AT + slot * STATUS_LEN;
        self.io.bytes()[at..at + 64].fill(0);
        let list = [(self.io.phys() + at as u64, STATUS_LEN as u32)];
        c.queue_list(device, self.status, stream, &list).map_err(|_| "cannot queue the status pipe")
    }

    /// Notes what the status units say that have arrived for the first `count` streams, also those of a batch that
    /// fails and whose answers nobody gets.
    fn note_arrived(&mut self, count: usize) {
        for n in 0..count {
            let at = STATUS_AT + n * STATUS_LEN;
            if let Some(iu::Iu::Sense { status, sense, deferred, .. }) = iu::parse(&self.io.bytes()[at..at + 64]) {
                self.note(status, sense, deferred);
            }
        }
    }

    /// The length of the status IU that arrived on `stream`.
    fn status_length(&self, c: &mut Controller, device: usize, stream: u16) -> Result<usize> {
        match c.pipe_take(device, self.status, stream) {
            Ok(Some(n)) => Ok(n.min(STATUS_LEN)),
            _ => Err("status pipe failed"),
        }
    }
}

/// The parser of what comes on the status pipe, against cut and lying units.
pub fn selftest() -> bool {
    iu::selftest()
}
