//! NVMe queue pairs: several commands are written to the submission queue behind one doorbell, their completions
//! are collected from the completion queue (phase bit) and acknowledged with one head doorbell. Everything the
//! device writes into a completion (command id, submission queue head) is checked against the queue before use.

use crate::dma::Dma;
use crate::irq;
use core::sync::atomic::{Ordering, fence};

/// Entries per queue (submission and completion).
pub const DEPTH: usize = 32;
/// Commands in flight at once; one PRP list page each. Less than `DEPTH`, so a batch never fills a queue.
pub const BATCH: usize = 8;
/// A command waits this long for its completion before the controller is reset.
const TIMEOUT_MS: u64 = 30_000;

pub struct Queue {
    submit: Dma,
    complete: Dma,
    tail: usize,
    head: usize,
    phase: u16,
    id: usize,
}

impl Queue {
    pub fn new(id: usize) -> Option<Queue> {
        Some(Queue { submit: Dma::new(4096)?, complete: Dma::new(4096)?, tail: 0, head: 0, phase: 1, id })
    }
    pub fn submit_addr(&self) -> u64 {
        self.submit.phys()
    }
    pub fn complete_addr(&self) -> u64 {
        self.complete.phys()
    }
    /// Back to empty, as after a controller reset. Only while the controller is off.
    pub fn clear(&mut self) {
        self.submit.bytes().fill(0);
        self.complete.bytes().fill(0);
        (self.tail, self.head, self.phase) = (0, 0, 1);
    }
}

#[derive(Default, Clone, Copy)]
pub struct Command {
    pub opcode: u8,
    pub nsid: u32,
    pub prp1: u64,
    pub prp2: u64,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
}

/// The doorbells of one controller and what a wait needs.
#[derive(Clone, Copy)]
pub struct Doorbells {
    pub base: usize,
    pub stride: usize,
    /// completions raise an interrupt (wake key `base`), so a long wait sleeps instead of spinning
    pub msi: bool,
    /// the PCI function, to switch off bus mastering when the controller is given up
    pub function: crate::pci::Function,
}

impl Doorbells {
    fn ring(&self, index: usize, value: usize) {
        unsafe { ((self.base + 0x1000 + index * self.stride) as *mut u32).write_volatile(value as u32) }
    }
}

/// What the completions of a batch said: bit `i` stands for `commands[i]`.
pub struct Completed {
    pub failed: u32,
    /// of the failed ones, those the controller allows to try again (Do Not Retry clear)
    pub retry: u32,
}

/// The controller did not answer in time, is in fatal status, or answered with nonsense: it must be reset before the
/// buffers of the commands are let go.
pub enum Fault {
    Timeout,
    Nonsense,
}

/// Issues up to `BATCH` commands at once and waits for all of them.
pub fn submit(q: &mut Queue, bells: Doorbells, commands: &[Command]) -> Result<Completed, Fault> {
    assert!(commands.len() <= BATCH);
    let first = q.tail;
    let mut outstanding = 0u32; // one bit per command id; the id is the submission slot
    for c in commands {
        let at = q.tail * 64;
        q.submit.bytes()[at..at + 64].fill(0);
        let words = [
            (0, c.opcode as u32 | (q.tail as u32) << 16),
            (1, c.nsid),
            (6, c.prp1 as u32),
            (7, (c.prp1 >> 32) as u32),
            (8, c.prp2 as u32),
            (9, (c.prp2 >> 32) as u32),
            (10, c.cdw10),
            (11, c.cdw11),
            (12, c.cdw12),
        ];
        for (i, w) in words {
            q.submit.write32(at + i * 4, w);
        }
        outstanding |= 1 << q.tail;
        q.tail = (q.tail + 1) % DEPTH;
    }
    fence(Ordering::SeqCst);
    bells.ring(2 * q.id, q.tail);

    let mut done = Completed { failed: 0, retry: 0 };
    let csts = (bells.base + 0x1C) as *const u32;
    while outstanding != 0 {
        let entry = q.complete.ptr() as usize + q.head * 16;
        let phase = q.phase;
        let there = || (unsafe { ((entry + 14) as *const u16).read_volatile() } & 1) == phase;
        // CSTS.CFS: a controller in fatal status completes nothing more
        irq::wait_for(bells.base, TIMEOUT_MS, bells.msi, || there() || unsafe { csts.read_volatile() } & 2 != 0);
        if !there() {
            return Err(Fault::Timeout);
        }
        // every completion that is there already, then one head doorbell for all of them
        loop {
            let entry = q.complete.ptr() as usize + q.head * 16;
            let dword3 = unsafe { ((entry + 12) as *const u32).read_volatile() };
            if (dword3 >> 16) as u16 & 1 != q.phase {
                break;
            }
            fence(Ordering::Acquire);
            let sq_head = unsafe { ((entry + 8) as *const u32).read_volatile() } & 0xFFFF;
            let cid = (dword3 & 0xFFFF) as usize;
            if sq_head as usize >= DEPTH || cid >= DEPTH || outstanding & 1 << cid == 0 {
                return Err(Fault::Nonsense);
            }
            outstanding &= !(1 << cid);
            let bit = 1 << ((cid + DEPTH - first) % DEPTH);
            if dword3 >> 17 != 0 {
                done.failed |= bit;
                if dword3 >> 31 == 0 {
                    done.retry |= bit;
                }
            }
            q.head = (q.head + 1) % DEPTH;
            if q.head == 0 {
                q.phase ^= 1;
            }
            if outstanding == 0 {
                break;
            }
        }
        bells.ring(2 * q.id + 1, q.head);
    }
    fence(Ordering::SeqCst);
    Ok(done)
}

/// PRP entries for `len` bytes at the (physical, dword aligned) address `start`; a third page or more goes
/// into `list` (one page, so at most 512 pages per command).
pub fn prps(start: u64, len: usize, list: &mut [u8]) -> (u64, u64) {
    let first_page = start & !0xFFF;
    let pages = ((start & 0xFFF) as usize + len).div_ceil(4096);
    match pages {
        0 | 1 => (start, 0),
        2 => (start, first_page + 4096),
        _ => {
            assert!(pages - 1 <= list.len() / 8);
            for i in 1..pages {
                let page = first_page + i as u64 * 4096;
                list[(i - 1) * 8..i * 8].copy_from_slice(&page.to_le_bytes());
            }
            (start, crate::phys::of(list.as_ptr()))
        }
    }
}
