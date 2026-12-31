//! What `wait4` and `waitid` of a tracer see: the stops of its tracees and the ends of those that are not its own
//! children.

use super::*;

/// The status `wait4` gives for a thread whose program ends with `code` (128 plus the signal for a kill).
pub(super) fn ended_status(code: i32) -> u32 {
    match super::super::wait::ended_by(code) {
        Some(signal) => signal,
        None => (code as u32 & 0xFF) << 8,
    }
}

impl Process {
    /// The next report of a tracee that `pid` means (<= 0: any): its thread id and the status. Unless `keep`, it is
    /// told once.
    pub(in crate::process) fn traced_report(&self, pid: i64, keep: bool, ends: bool) -> Option<(u32, u32)> {
        let list: Vec<Arc<Tracee>> = self.shared.trace.lock().clone();
        for record in list {
            if pid > 0 && !record.is(pid) {
                continue;
            }
            let mut state = record.state.lock();
            if state.tracer != self.id {
                continue;
            }
            if let Some(status) = state.exited.filter(|_| ends) {
                drop(state);
                if !keep {
                    forget(&self.shared, &record);
                }
                return Some((record.tid(), status));
            }
            if let Some(stop) = state.stop
                && !state.reported
                && state.resume.is_none()
            {
                state.reported = !keep;
                return Some((record.tid(), stop.status));
            }
        }
        None
    }

    /// Is there a tracee that `pid` means, for which `wait4` may wait?
    pub(in crate::process) fn traces(&self, pid: i64) -> bool {
        let list = self.shared.trace.lock();
        list.iter().any(|t| (pid <= 0 || t.is(pid)) && t.state.lock().tracer == self.id)
    }
}
