//! Job control: the stop signals stop the whole program until `SIGCONT`, and the parent hears of both through `wait4`
//! and `waitid` (`WUNTRACED`, `WCONTINUED`). A traced thread stops for its tracer instead (`trace/stop.rs`).

use super::signals::Info;
use super::*;

const SIGHUP: u64 = 1;
const SIGINT: u64 = 2;
const SIGKILL: u64 = 9;
const SIGCONT: u64 = 18;
const SIGSTOP: u64 = 19;
/// SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU.
const STOPPING: u64 = 0xF << (SIGSTOP - 1);
/// The status of `wait4` for a program that `SIGCONT` set going again.
pub(super) const CONTINUED: u32 = 0xFFFF;
/// In `Own::child_gone`, the code of a child that did not end: minus its `wait4` status.
pub(super) const CLD_STOPPED: i32 = 5;
pub(super) const CLD_CONTINUED: i32 = 6;

pub(super) fn stops(signal: u64) -> bool {
    (SIGSTOP..SIGSTOP + 4).contains(&signal)
}

/// What the `SIGCHLD` handler is told about a child that stopped or goes on, from that code.
pub(super) fn told(info: &mut Info, code: i32) {
    let status = -code as u32;
    (info.code, info.status) =
        if status == CONTINUED { (CLD_CONTINUED, SIGCONT as u32) } else { (CLD_STOPPED, status >> 8) };
}

impl Own {
    /// `signal` was just sent to the program: `SIGCONT` sets it going whatever it does with the signal, and takes
    /// waiting stop signals away; a stop signal takes a waiting `SIGCONT` away. True if that changed what the parent
    /// has to hear.
    pub(super) fn job_signal(&self, signal: u64) -> bool {
        if signal == SIGCONT {
            self.pending.fetch_and(!STOPPING, Ordering::AcqRel);
            self.targets.drop_pending(STOPPING);
            let stopped = self.stopped.swap(0, Ordering::AcqRel) != 0;
            if stopped {
                self.change.store(CONTINUED, Ordering::Release);
                task::wake(key(&self.stopped));
            }
            return stopped;
        }
        if stops(signal) {
            self.pending.fetch_and(!(1 << (SIGCONT - 1)), Ordering::AcqRel);
            self.targets.drop_pending(1 << (SIGCONT - 1));
        }
        if signal == SIGKILL {
            task::wake(key(&self.stopped));
        }
        false
    }

    /// Tells the parent that the program stopped or goes on.
    pub(super) fn report_change(&self, id: u32, status: u32) {
        let Some(parent) = self.parent.upgrade() else { return };
        if !parent.no_child_stop.load(Ordering::Acquire) {
            parent.child_gone.store((id as u64) << 32 | (-(status as i32)) as u32 as u64, Ordering::Release);
            parent.pending.fetch_or(1 << (sigfault::SIGCHLD - 1), Ordering::AcqRel);
        }
    }
}

impl Process {
    /// The default action of a stop signal. One from a terminal to a program that the shell started is dropped, as
    /// Linux does for an orphaned process group.
    pub(super) fn stop_program(&mut self, signal: u64) {
        if signal != SIGSTOP && !self.has_parent() {
            return;
        }
        let status = (signal as u32) << 8 | 0x7F;
        self.own.stops.fetch_add(1, Ordering::AcqRel);
        self.own.stopped.store(signal as u32, Ordering::Release);
        // a parent that traces this thread hears of the stop from the thread itself
        if !self.traced_by_parent() {
            self.own.change.store(status, Ordering::Release);
            self.own.report_change(self.id, status);
        }
        task::wake(key(&self.shared.family)); // wait4
    }

    fn has_parent(&self) -> bool {
        !self.own.parent.ptr_eq(&alloc::sync::Weak::new())
    }

    fn traced_by_parent(&self) -> bool {
        let Some(record) = super::trace::mine(self) else { return false };
        let tracer = record.state.lock().tracer;
        let parent = self.own.parent.upgrade();
        let table = self.shared.table.lock();
        parent.is_some_and(|p| table.iter().any(|(id, own)| *id == tracer && Arc::ptr_eq(own, &p)))
    }

    /// Lies still while the program is stopped. A traced thread stops for its tracer instead, once, and runs when
    /// that lets it.
    pub(super) fn hold_while_stopped(&mut self, frame: &mut Frame) {
        if self.own.stopped.load(Ordering::Acquire) == 0 {
            return;
        }
        let interrupts = cpu::interrupts_enabled();
        cpu::sti();
        loop {
            let signal = u64::from(self.own.stopped.load(Ordering::Acquire));
            if signal == 0 {
                break;
            }
            let pending = self.own.pending.load(Ordering::Acquire) | self.own.targets.of(task::current_tid());
            let ending = self.shared.kill.load(Ordering::Acquire) || self.own.exiting.load(Ordering::Acquire);
            if pending & 1 << (SIGKILL - 1) != 0 || ending || self.replaced() {
                break;
            }
            if self.own.traced.load(Ordering::Acquire) != 0 && super::trace::mine(self).is_some() {
                self.trace_group_stop(frame, signal);
                break;
            }
            // nobody is left to say go on: a parent that ends takes the program's terminal with it (Linux sends
            // SIGHUP and SIGCONT); the shell's own program goes on for Ctrl+C
            let orphaned =
                self.has_parent() && self.own.parent.upgrade().is_none_or(|p| p.ended.load(Ordering::Acquire));
            if orphaned || !self.has_parent() && pending & 1 << (SIGINT - 1) != 0 {
                if orphaned {
                    self.own.pending.fetch_or(1 << (SIGHUP - 1), Ordering::AcqRel);
                }
                self.own.stopped.store(0, Ordering::Release);
                break;
            }
            task::wait(key(&self.own.stopped), 2);
        }
        if !interrupts {
            cpu::cli();
        }
    }
}
