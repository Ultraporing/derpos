//! The output stream's buffer completion interrupt (IOC): every buffer list entry marked for it raises an MSI
//! message when the controller has played it. The handler only counts and wakes; whoever waits looks at the
//! position itself. Without MSI the waits fall back to the timer tick.

use super::{SD_STS, task};
use crate::irq::{self, Claim};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Interrupt control: global enable and one enable bit per stream (input streams first).
const INTCTL: usize = 0x20;

static COMPLETIONS: AtomicU64 = AtomicU64::new(0);
static ON: AtomicBool = AtomicBool::new(false);
/// The output stream's registers (controller base plus stream offset), for the handler.
static STREAM: AtomicUsize = AtomicUsize::new(0);

pub(super) fn key() -> usize {
    &COMPLETIONS as *const AtomicU64 as usize
}

/// MSI handler: claims the message only if the stream says a buffer is complete, and acknowledges that, so that
/// the controller can send the next one.
fn completed(_: u64) -> Claim {
    let stream = STREAM.load(Ordering::Acquire);
    if stream == 0 {
        return Claim::NotMine;
    }
    // SAFETY: the controller's registers, mapped uncached for good; a byte register, written back to clear
    let status = unsafe { ((stream + SD_STS) as *const u8).read_volatile() };
    if status & 4 == 0 {
        return Claim::NotMine;
    }
    unsafe { ((stream + SD_STS) as *mut u8).write_volatile(4) };
    COMPLETIONS.fetch_add(1, Ordering::Release);
    task::wake(key());
    Claim::Woke
}

/// Routes the controller's interrupt for the output stream at register offset `stream` (number `index`) to the
/// handler. False if the controller cannot send MSI messages.
pub(super) fn enable(f: crate::pci::Function, base: usize, stream: usize, index: usize) -> bool {
    if index > 29 {
        return false;
    }
    STREAM.store(base + stream, Ordering::Release);
    if f.message_interrupt("hda", completed, 0).is_none() {
        STREAM.store(0, Ordering::Release);
        return false;
    }
    // SAFETY: as above
    unsafe { ((base + INTCTL) as *mut u32).write_volatile(1 << 31 | 1 << index) };
    ON.store(true, Ordering::Release);
    true
}

pub(super) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// How many buffers have completed so far.
pub(super) fn completions() -> u64 {
    COMPLETIONS.load(Ordering::Acquire)
}

/// Sleeps until a buffer completes after `seen`, at most `ticks` timer ticks (all of them without interrupt).
pub(super) fn wait(seen: u64, ticks: u64) {
    if on() {
        irq::sleep_unless(key(), ticks, || completions() != seen);
    } else {
        task::sleep(ticks);
    }
}

/// Waits until a buffer completes after `seen` or `done()` holds, at most `ms`. False on a timeout.
pub(super) fn wait_until(seen: u64, ms: u64, mut done: impl FnMut() -> bool) -> bool {
    if on() {
        return irq::wait_for(key(), ms, true, || completions() != seen || done());
    }
    let end = crate::cpu::Deadline::after_ms(ms);
    while !end.expired() {
        if done() {
            return true;
        }
        task::sleep(1);
    }
    false
}
