//! The threads of one process as signal targets: which of them still run, and the signals sent to one of them
//! (`tkill`, `tgkill`). Signals sent to the process stay in `Own::pending`.

use crate::sync::Lock;
use crate::task;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

struct Target {
    tid: u32,
    pending: u64, // bit n-1 is signal n
    handle: task::Handle,
}

#[derive(Default)]
pub(super) struct Targets {
    list: Lock<Vec<Target>>,
    any: AtomicU64, // the pending bits of all entries together, to look without the lock
}

impl Targets {
    /// A new thread of this process. The caller holds the process lock, so that no `tkill` can miss it.
    pub fn add(&self, tid: u32, handle: task::Handle) {
        let mut list = self.list.lock();
        list.retain(|t| !t.handle.finished());
        list.push(Target { tid, pending: 0, handle });
        self.union(&list);
    }

    fn union(&self, list: &[Target]) {
        self.any.store(list.iter().fold(0, |bits, t| bits | t.pending), Ordering::Release);
    }

    /// The threads that run.
    pub fn threads(&self) -> Vec<u32> {
        self.list.lock().iter().filter(|t| !t.handle.finished()).map(|t| t.tid).collect()
    }

    /// Takes `signal` from the thread `tid`.
    pub fn drop_signal(&self, tid: u32, signal: u64) {
        let mut list = self.list.lock();
        list.iter_mut().filter(|t| t.tid == tid).for_each(|t| t.pending &= !(1 << (signal - 1)));
        self.union(&list);
    }

    /// Takes the signals `bits` from all threads.
    pub fn drop_pending(&self, bits: u64) {
        let mut list = self.list.lock();
        list.iter_mut().for_each(|t| t.pending &= !bits);
        self.union(&list);
    }

    /// Queues `signal` (0: only asks) for the running thread `tid`; false if there is none.
    pub fn send(&self, tid: u32, signal: u64) -> bool {
        let mut list = self.list.lock();
        let Some(target) = list.iter_mut().find(|t| t.tid == tid && !t.handle.finished()) else { return false };
        if signal != 0 {
            target.pending |= 1 << (signal - 1);
        }
        self.union(&list);
        true
    }

    /// Is any thread's own signal waiting?
    pub fn any(&self) -> bool {
        self.any.load(Ordering::Acquire) != 0
    }

    pub fn of(&self, tid: u32) -> u64 {
        self.list.lock().iter().find(|t| t.tid == tid).map_or(0, |t| t.pending)
    }

    /// Takes the signal `bit` from the thread; false if it has none.
    pub fn take(&self, tid: u32, bit: u64) -> bool {
        let mut list = self.list.lock();
        let Some(target) = list.iter_mut().find(|t| t.tid == tid && t.pending & bit != 0) else { return false };
        target.pending &= !bit;
        self.union(&list);
        true
    }

    /// The running thread `old` goes by `new` from now on (`execve`); the thread that had that id has ended.
    pub fn rename(&self, old: u32, new: u32) {
        let mut list = self.list.lock();
        list.retain(|t| t.tid != new);
        list.iter_mut().filter(|t| t.tid == old).for_each(|t| t.tid = new);
        self.union(&list);
    }

    /// Does a thread other than `tid` still run (or has not yet left its page tables)?
    pub fn others_running(&self, tid: u32) -> bool {
        self.list.lock().iter().any(|t| t.tid != tid && !t.handle.finished())
    }
}

impl Targets {
    /// The ids of the threads that still run (a thread snapshot).
    pub fn ids(&self) -> Vec<u32> {
        self.list.lock().iter().filter(|t| !t.handle.finished()).map(|t| t.tid).collect()
    }
}
