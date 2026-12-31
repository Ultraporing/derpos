//! What `execve` does to the record of a traced thread.

use super::*;

/// `execve` replaced the program of a traced thread: an event, or (for one that was not seized) a SIGTRAP. Its
/// breakpoints belonged to the old program; its mode is the new one's, and so is the number its `execve` shows.
/// `former` is the thread id it called with: the first thread's record goes, and it takes that place.
pub fn note_exec(p: &Process, former: u32) {
    let tid = task::current_tid();
    if tid != former {
        let records = p.shared.trace.lock().clone();
        records.iter().filter(|t| t.tid() == tid).for_each(|t| forget(&p.shared, t));
        records.iter().filter(|t| t.tid() == former).for_each(|t| t.tid.store(tid, Ordering::Release));
    }
    let Some(record) = mine(p) else { return };
    if let Some(control) = task::control(None) {
        task::set_control_watches(&control, Default::default());
    }
    let compat = p.compat_root != 0;
    record.compat.store(compat, Ordering::Release);
    let mut state = record.state.lock();
    state.in_call = state.in_call.map(|_| if compat { 11 } else { 59 });
    if state.options & TRACE_EXEC != 0 {
        state.event = Some((EVENT_EXEC, u64::from(former)));
    } else if !state.seized {
        drop(state);
        p.own.targets.send(tid, SIGTRAP);
    }
}
