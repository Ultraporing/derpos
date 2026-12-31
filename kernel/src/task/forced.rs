//! A context set on a thread that is inside a system call. Its user frame still belongs to the call, which writes its
//! result there and may leave with `sysret` (rcx and r11 lost). So what was set waits here and goes into the frame as
//! the last thing before the thread is back in user mode: it wins over whatever the call did, as on Windows.

use super::control::Control;
use super::rq::with_local;
use crate::cpu::{Frame, SYSCALL_MARK};
use core::sync::atomic::{AtomicU32, Ordering};

/// Which registers of a frame were set: bits 0 to 14 are `Frame::saved`, then rip, rsp and rflags.
pub const RIP: u32 = 1 << 15;
pub const RSP: u32 = 1 << 16;
pub const FLAGS: u32 = 1 << 17;

/// How many threads have a context waiting: the way back to user mode looks only then.
static WAITING: AtomicU32 = AtomicU32::new(0);

/// The registers that `mask` names, from `from` into `to`.
fn overlay(to: &mut Frame, from: &Frame, mask: u32) {
    for (i, value) in to.saved.iter_mut().enumerate() {
        if mask >> i & 1 != 0 {
            *value = from.saved[i];
        }
    }
    for (bit, to, from) in
        [(RIP, &mut to.rip, from.rip), (RSP, &mut to.rsp, from.rsp), (FLAGS, &mut to.rflags, from.rflags)]
    {
        if mask & bit != 0 {
            *to = from;
        }
    }
}

impl Control {
    /// `act` on the user registers of a thread inside a system call: it sees them as they will be, and what it says
    /// it set (the mask) waits for the way out. The frame itself stays the call's. The thread holds still.
    pub(super) fn waiting_frame<R>(&self, frame: &Frame, act: impl FnOnce(&mut Frame) -> (R, u32)) -> R {
        let mut slot = self.forced.lock();
        let mut seen = *frame;
        if let Some((forced, mask)) = slot.as_ref() {
            overlay(&mut seen, forced, *mask);
        }
        let (result, set) = act(&mut seen);
        if set != 0 {
            let mask = slot.as_ref().map_or(0, |s| s.1);
            if slot.replace((seen, mask | set)).is_none() {
                WAITING.fetch_add(1, Ordering::Release);
            }
        }
        result
    }

    /// The thread ended before it got back: nothing waits any more.
    pub(super) fn drop_forced(&self) {
        if self.forced.lock().take().is_some() {
            WAITING.fetch_sub(1, Ordering::Release);
        }
    }
}

/// The running thread is about to go back to user mode with `frame`.
pub fn apply_forced(frame: *mut Frame) {
    if WAITING.load(Ordering::Acquire) == 0 {
        return;
    }
    with_local(|rq, _| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        let user = unsafe { (*rq.current).user.as_deref() };
        let Some((forced, mask)) = user.and_then(|u| u.control.forced.lock().take()) else { return };
        WAITING.fetch_sub(1, Ordering::Release);
        // SAFETY: the frame that is about to be resumed
        let frame = unsafe { &mut *frame };
        overlay(frame, &forced, mask);
        if frame.vector == SYSCALL_MARK as u64 {
            frame.vector = 0x81; // `iretq`: `sysret` would overwrite rcx and r11
        }
    });
}
