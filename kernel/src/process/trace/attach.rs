//! Who may trace whom, and how tracing begins: `PTRACE_ATTACH`, `SEIZE` and `TRACEME`.

use super::*;

const EPERM: i64 = -1;
const EINTR: i64 = -4;

impl Process {
    /// The process and thread that `pid` names, among those of this run.
    fn trace_target(&self, pid: i64) -> Option<(u32, u32, Arc<Own>)> {
        let table = self.shared.table.lock();
        let leader = table.iter().find(|(id, _)| *id as i64 == pid);
        if let Some((id, own)) = leader {
            return Some((own.first.load(Ordering::Acquire), *id, own.clone()));
        }
        let tid = u32::try_from(pid).ok()?;
        table.iter().find(|(_, own)| own.targets.send(tid, 0)).map(|(id, own)| (tid, *id, own.clone()))
    }

    /// Is `pid` a child, grandchild... of this process?
    fn has_descendant(&self, pid: u32) -> bool {
        let table = self.shared.table.lock();
        let parent_of = |id: u32| table.iter().find(|p| p.0 == id).map(|p| p.1.about.lock().parent_id());
        let mut at = pid;
        for _ in 0..table.len() {
            match parent_of(at) {
                Some(parent) if parent == self.id => return true,
                Some(parent) => at = parent,
                None => break,
            }
        }
        false
    }

    /// May this process start to trace the process `pid` (`own`)? Linux with Yama's `ptrace_scope` 1.
    pub(in crate::process) fn may_trace(&self, pid: u32, own: &Own) -> bool {
        let allowed = own.ptracer.load(Ordering::Acquire);
        pid != self.id
            && !own.windows.load(Ordering::Acquire)
            && !own.undumpable.load(Ordering::Acquire)
            && (self.has_descendant(pid) || allowed == self.id || allowed == ANY_TRACER)
    }

    pub(super) fn trace_attach(&mut self, pid: i64, seize: bool, options: u64) -> i64 {
        let Some((_, group, own)) = self.trace_target(pid) else { return ESRCH };
        // before any wait: an own thread that attaches while another one is in `execve` would be waited for by it
        if !self.may_trace(group, &own) {
            return EPERM;
        }
        // an `execve` changes thread ids and the mode: under the target's lock none is between its steps, and one
        // that waits for its other threads to end is waited for
        self.own.unlock();
        own.lock();
        while own.execing.load(Ordering::Acquire) != 0 {
            own.unlock();
            task::wait(key(&own.execing), 1);
            self.own.lock();
            let killed = self.killed_waiting();
            self.own.unlock();
            if killed {
                self.own.lock();
                return EINTR;
            }
            own.lock();
        }
        let result = self.attach_locked(pid, seize, options);
        own.unlock();
        self.own.lock();
        result
    }

    /// Is the caller about to end, so that a wait has to give up (Linux's killable wait)?
    fn killed_waiting(&self) -> bool {
        let mut ready = self.ready_signals();
        let mut fatal = false;
        while ready != 0 {
            let signal = ready.trailing_zeros() as u64 + 1;
            ready &= ready - 1;
            // not the ones that stop, and not the ones ignored by default
            fatal |= self.handlers[signal as usize].handler == 0
                && !(19..=22).contains(&signal)
                && !super::super::sigfault::ignored_by_default(signal);
        }
        fatal || self.shared.kill.load(Ordering::Acquire) || self.own.exiting.load(Ordering::Acquire) || self.replaced()
    }

    fn attach_locked(&mut self, pid: i64, seize: bool, options: u64) -> i64 {
        let Some((tid, group, own)) = self.trace_target(pid) else { return ESRCH };
        // a thread that has ended (a zombie) is refused like one the caller may not trace
        if !self.may_trace(group, &own) || !own.targets.send(tid, 0) {
            return EPERM;
        }
        if seize && options & !u64::from(OPTIONS) != 0 {
            return EIO;
        }
        let mut state = State::new(self.id, if seize { options as u32 } else { 0 }, seize);
        state.attaching = !seize;
        let compat = own.compat.load(Ordering::Acquire);
        if !enter(&self.shared, Tracee::new(tid, group, own.clone(), compat, state)) {
            return EPERM;
        }
        if !seize {
            own.targets.send(tid, SIGSTOP);
        }
        0
    }

    /// PTRACE_TRACEME: the parent traces this thread from now on.
    pub(super) fn trace_me(&mut self) -> i64 {
        let parent = self.parent_id();
        let there = self.shared.table.lock().iter().any(|(id, _)| *id == parent);
        if !there || mine(self).is_some() {
            return EPERM;
        }
        let state = State::new(parent, 0, false);
        let (own, compat) = (self.own.clone(), self.compat_root != 0);
        let tid = task::current_tid();
        if enter(&self.shared, Tracee::new(tid, self.id, own, compat, state)) { 0 } else { EPERM }
    }
}
