//! The per-CPU run queues. Every CPU has its own, behind its own short-held lock on its own cache lines: the ready
//! threads in one FIFO per MLFQ level, and the threads that sleep or wait on this CPU. The lists are linked through
//! the threads, so the interrupt path never allocates. A CPU blocks only on its own lock; to steal it just tries
//! another's, so two locks never wait for each other.

use super::MAX_CPUS;
use super::mlfq::LEVELS;
use super::thread::{Link, Thread};
use crate::cpu;
use crate::sync::Lock;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// What other CPUs may read without the lock (and so may be a little stale), on a line of their own.
#[repr(align(128))]
pub(super) struct Hint {
    pub ready: AtomicU32,
    pub sleepers: AtomicU32,
    pub apic: AtomicU32,
    pub switches: AtomicU64,
    pub steals: AtomicU64,
    /// The console of the thread that runs now (`task::console`), readable without the lock.
    pub console: AtomicU8,
}

pub(super) static HINTS: [Hint; MAX_CPUS] = [const {
    Hint {
        ready: AtomicU32::new(0),
        sleepers: AtomicU32::new(0),
        apic: AtomicU32::new(0),
        switches: AtomicU64::new(0),
        steals: AtomicU64::new(0),
        console: AtomicU8::new(0),
    }
}; MAX_CPUS];

#[repr(align(128))]
pub(super) struct Padded(pub Lock<Rq>);

pub(super) static RQ: [Padded; MAX_CPUS] = [const { Padded(Lock::new(Rq::new())) }; MAX_CPUS];

/// The CPUs that run their idle thread right now (a bit each); a waker claims one by clearing its bit.
pub(super) static IDLE: AtomicU64 = AtomicU64::new(0);

/// Registered CPUs; 0 until `init`.
static COUNT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn count() -> usize {
    COUNT.load(Ordering::Acquire)
}

pub(super) fn set_count(n: usize) {
    COUNT.store(n, Ordering::Release)
}

pub(super) fn this_cpu(count: usize) -> usize {
    let id = cpu::apic_id();
    (0..count).find(|&i| HINTS[i].apic.load(Ordering::Relaxed) == id).unwrap_or(0)
}

/// Runs `act` with the lock of the calling CPU, which cannot change meanwhile. None before the scheduler runs.
pub(super) fn with_local<R>(act: impl FnOnce(&mut Rq, usize) -> R) -> Option<R> {
    let count = count();
    if count == 0 {
        return None;
    }
    let was_on = cpu::interrupts_enabled();
    cpu::cli();
    let cpu = this_cpu(count);
    let result = act(&mut RQ[cpu].0.lock(), cpu);
    if was_on {
        cpu::sti();
    }
    Some(result)
}

#[derive(Clone, Copy)]
struct Fifo {
    head: *mut Thread,
    tail: *mut Thread,
}

pub(super) struct Rq {
    pub current: *mut Thread,
    pub idle: *mut Thread,
    pub lifted: u64, // the tick of the last priority lift
    pub cpu: usize,
    levels: [Fifo; LEVELS],
    sleepers: *mut Thread,
    queued: u32,
    sleeping: u32,
}

unsafe impl Send for Rq {}

impl Rq {
    pub const fn new() -> Rq {
        Rq {
            current: null_mut(),
            idle: null_mut(),
            lifted: 0,
            cpu: 0,
            levels: [Fifo { head: null_mut(), tail: null_mut() }; LEVELS],
            sleepers: null_mut(),
            queued: 0,
            sleeping: 0,
        }
    }

    fn publish(&self) {
        HINTS[self.cpu].ready.store(self.queued, Ordering::Relaxed);
        HINTS[self.cpu].sleepers.store(self.sleeping, Ordering::Relaxed);
    }

    /// Appends a ready thread to its level.
    pub fn push(&mut self, t: *mut Thread) {
        let th = unsafe { &mut *t };
        th.link = Link::Queue;
        th.next = null_mut();
        th.home = self.cpu;
        let level = &mut self.levels[th.priority.level() as usize];
        match unsafe { level.tail.as_mut() } {
            Some(tail) => tail.next = t,
            None => level.head = t,
        }
        level.tail = t;
        self.queued += 1;
        self.publish();
    }

    /// The first thread of the highest level that may run now: its stack is free (or it is `allow`, the thread
    /// that is running here), and for a thief it is not pinned.
    pub fn pop(&mut self, allow: *mut Thread, thief: bool) -> *mut Thread {
        for level in 0..LEVELS {
            let (mut previous, mut p) = (null_mut::<Thread>(), self.levels[level].head);
            while let Some(th) = unsafe { p.as_mut() } {
                if (p == allow || th.on_cpu.load(Ordering::Acquire) == 0) && !(thief && th.pin.is_some()) {
                    match unsafe { previous.as_mut() } {
                        Some(before) => before.next = th.next,
                        None => self.levels[level].head = th.next,
                    }
                    if self.levels[level].tail == p {
                        self.levels[level].tail = previous;
                    }
                    th.link = Link::None;
                    th.next = null_mut();
                    self.queued -= 1;
                    self.publish();
                    return p;
                }
                (previous, p) = (p, th.next);
            }
        }
        null_mut()
    }

    /// Links a thread that waits or sleeps.
    pub fn add_sleeper(&mut self, t: *mut Thread) {
        let th = unsafe { &mut *t };
        if th.link == Link::Sleepers {
            return;
        }
        (th.link, th.next, th.home) = (Link::Sleepers, self.sleepers, self.cpu);
        self.sleepers = t;
        self.sleeping += 1;
        self.publish();
    }

    /// Unlinks a thread from the sleepers, if it is one.
    pub fn remove_sleeper(&mut self, t: *mut Thread) {
        if unsafe { (*t).link } != Link::Sleepers {
            return;
        }
        let mut link: *mut *mut Thread = &mut self.sleepers;
        while let Some(th) = unsafe { (*link).as_mut() } {
            if unsafe { *link } == t {
                unsafe { *link = th.next };
                th.link = Link::None;
                th.next = null_mut();
                self.sleeping -= 1;
                self.publish();
                return;
            }
            link = &mut th.next;
        }
    }

    /// Unlinks the sleepers for which `due` says yes and returns them, linked through `next`.
    pub fn take_sleepers(&mut self, mut due: impl FnMut(&mut Thread) -> bool) -> *mut Thread {
        let mut taken = null_mut::<Thread>();
        let mut link: *mut *mut Thread = &mut self.sleepers;
        while let Some(th) = unsafe { (*link).as_mut() } {
            if due(th) {
                let t = unsafe { *link };
                unsafe { *link = th.next };
                (th.link, th.next) = (Link::None, taken);
                taken = t;
                self.sleeping -= 1;
            } else {
                link = &mut th.next;
            }
        }
        self.publish();
        taken
    }

    /// Priority aging: everybody goes back to the top level.
    pub fn lift_all(&mut self) {
        for level in 1..LEVELS {
            let moved = core::mem::replace(&mut self.levels[level], Fifo { head: null_mut(), tail: null_mut() });
            if !moved.head.is_null() {
                match unsafe { self.levels[0].tail.as_mut() } {
                    Some(tail) => tail.next = moved.head,
                    None => self.levels[0].head = moved.head,
                }
                self.levels[0].tail = moved.tail;
            }
        }
        for start in [self.levels[0].head, self.sleepers] {
            let mut p = start;
            while let Some(th) = unsafe { p.as_mut() } {
                th.priority.lift();
                p = th.next;
            }
        }
        if let Some(th) = unsafe { self.current.as_mut() } {
            th.priority.lift();
        }
    }
}
