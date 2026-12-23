//! The thread pool of a Windows program: work, timer and wait objects, and the worker threads that run their callbacks.
//!
//! A worker is an ordinary thread of the program whose function is the stub `TpWorker`. Each time the system call
//! returns a callback to run (`Done::Enter`), the callback's `ret` lands on the stub again, so a worker needs no state
//! of its own on the stack. All workers share one queue; the kernel keeps no timers: an idle worker looks at the
//! timers and the waits when it wakes, and sleeps until the next one is due. The state is changed under the process
//! lock; `TpWorker` and the functions that wait for callbacks take it by hand around the short parts, since they sleep.
//!
//! The objects of the program are handles into a table (not addresses): a program that forges one finds nothing. The
//! callbacks of the program run in a private pool exactly like in the default one: the pool functions only count.

use super::sync::{WAIT_FAILED, WAIT_TIMEOUT};
use super::*;
use alloc::collections::VecDeque;

/// The handles of pool objects lie from here: the slot, and a count of how often it was used, in the low bits.
const HANDLE_BASE: u64 = 0x7300_0000_0000;
/// What a callback gets as its instance; the worker is known by its thread.
pub(super) const INSTANCE: u64 = 0x7200_0000_0000;
/// The most objects and queued callbacks a program may have: it decides the numbers, the kernel holds the lists.
const OBJECT_LIMIT: usize = 1024;
const QUEUE_LIMIT: usize = 4096;
const WORKER_LIMIT: u32 = 16;
const WORKER_STACK: u64 = 256 << 10;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Work,
    Timer,
    Wait,
    /// A cleanup group or a pool: only a handle.
    Group,
    Pool,
}

pub(super) struct Object {
    pub(super) kind: Kind,
    pub(super) callback: u64,
    pub(super) context: u64,
    pub(super) group: u64,
    /// Callbacks queued or running.
    pub(super) pending: u32,
    /// `Close...` was called: the slot is free when the last callback ended.
    pub(super) closed: bool,
    /// Timer: the tick of the next callback (0: not set); wait: the tick of the timeout (0: none).
    pub(super) due: u64,
    pub(super) period: u64,
    /// Wait: the handle waited for, while `armed`.
    pub(super) target: u64,
    pub(super) armed: bool,
    /// A timer or wait of the older functions (legacypool.rs).
    pub(super) old: Option<Old>,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Old {
    /// Wait: the timeout in milliseconds with which it is armed again after its callback; None: it runs once.
    pub(super) again: Option<u64>,
    /// The event to set when the last callback of the closed object ended.
    pub(super) done: u64,
}

impl Object {
    pub(super) fn new(kind: Kind, callback: u64, context: u64, group: u64) -> Self {
        Object {
            kind,
            callback,
            context,
            group,
            pending: 0,
            closed: false,
            due: 0,
            period: 0,
            target: 0,
            armed: false,
            old: None,
        }
    }
}

struct Slot {
    generation: u32,
    object: Option<Object>,
}

/// A callback to run: the function and its arguments (the first is the instance).
pub(super) struct Job {
    slot: Option<usize>,
    callback: u64,
    args: [u64; 4],
}

impl Job {
    pub(super) fn new(slot: Option<usize>, callback: u64, args: [u64; 4]) -> Self {
        Job { slot, callback, args }
    }
}

struct Worker {
    tid: u32,
    /// The callback it runs: `Some(slot)` (the slot is None for a callback without an object).
    running: Option<Option<usize>>,
    /// `SetEventWhenCallbackReturns`
    event: u64,
}

#[derive(Default)]
pub(super) struct Pool {
    slots: Vec<Slot>,
    queue: VecDeque<Job>,
    workers: Vec<Worker>,
    spawned: u32,
    pub(super) maximum: u32,
    /// A word of the program's memory that changes whenever something happens; the workers and waiters sleep on it.
    signal: u64,
    stub: u64,
}

fn handle_of(slot: usize, generation: u32) -> u64 {
    HANDLE_BASE + (((generation as u64 & 0xFFFF) << 12 | slot as u64) << 4)
}

impl Pool {
    pub(super) fn add(&mut self, object: Object) -> Option<u64> {
        let free = self.slots.iter().position(|s| s.object.is_none());
        let index = match free {
            Some(i) => i,
            None if self.slots.len() < OBJECT_LIMIT => {
                self.slots.push(Slot { generation: 0, object: None });
                self.slots.len() - 1
            }
            None => return None,
        };
        self.slots[index].object = Some(object);
        Some(handle_of(index, self.slots[index].generation))
    }

    /// The slot of a handle that is an open object of this kind.
    pub(super) fn find(&self, handle: u64, kind: Kind) -> Option<usize> {
        let n = handle.checked_sub(HANDLE_BASE).filter(|n| n % 16 == 0 && n >> 4 < 1 << 28)? >> 4;
        let (index, generation) = ((n & 0xFFF) as usize, (n >> 12) as u32);
        let slot = self.slots.get(index).filter(|s| s.generation & 0xFFFF == generation)?;
        slot.object.as_ref().filter(|o| o.kind == kind && !o.closed).map(|_| index)
    }

    pub(super) fn object(&mut self, handle: u64, kind: Kind) -> Option<&mut Object> {
        let index = self.find(handle, kind)?;
        self.slots[index].object.as_mut()
    }

    pub(super) fn handle(&self, index: usize) -> u64 {
        handle_of(index, self.slots[index].generation)
    }

    fn release(&mut self, index: usize) {
        self.slots[index].object = None;
        self.slots[index].generation = self.slots[index].generation.wrapping_add(1);
    }

    /// `Close...`: the slot is free now, or when the callbacks that are queued or running have ended.
    pub(super) fn close(&mut self, index: usize) {
        let Some(object) = self.slots[index].object.as_mut() else { return };
        (object.closed, object.due, object.armed) = (true, 0, false);
        if object.pending == 0 {
            self.release(index);
        }
    }

    pub(super) fn enqueue(&mut self, job: Job) -> bool {
        if self.queue.len() >= QUEUE_LIMIT {
            return false;
        }
        if let Some(object) = job.slot.and_then(|i| self.slots[i].object.as_mut()) {
            object.pending = object.pending.saturating_add(1);
        }
        self.queue.push_back(job);
        true
    }

    /// A callback ended. The event to set, if the object was closed and waits for this.
    fn finished(&mut self, slot: Option<usize>) -> u64 {
        let Some(index) = slot else { return 0 };
        let Some(object) = self.slots[index].object.as_mut() else { return 0 };
        object.pending = object.pending.saturating_sub(1);
        if object.pending != 0 {
            return 0;
        }
        if object.closed {
            let done = object.old.map_or(0, |o| o.done);
            self.release(index);
            return done;
        }
        if let Some(again) = object.old.and_then(|o| o.again) {
            (object.armed, object.due) = (true, deadline_in(again).unwrap_or(0));
        }
        0
    }

    /// Whether the handle is a timer or wait of the older functions.
    pub(super) fn is_old(&self, handle: u64, kind: Kind) -> bool {
        self.find(handle, kind).is_some_and(|i| self.slots[i].object.as_ref().is_some_and(|o| o.old.is_some()))
    }

    /// Callbacks of the object that are queued and not started are dropped. How many were.
    pub(super) fn cancel_queued(&mut self, slots: &[usize]) -> u32 {
        let before = self.queue.len();
        let mut kept = VecDeque::new();
        while let Some(job) = self.queue.pop_front() {
            if job.slot.is_some_and(|i| slots.contains(&i)) {
                self.finished(job.slot);
            } else {
                kept.push_back(job);
            }
        }
        self.queue = kept;
        (before - self.queue.len()) as u32
    }

    /// The callbacks of the objects (queued or running).
    pub(super) fn pending_of(&self, slots: &[usize]) -> u32 {
        slots.iter().filter_map(|&i| self.slots[i].object.as_ref()).map(|o| o.pending).sum()
    }

    /// The open objects of a cleanup group.
    pub(super) fn members(&self, group: u64) -> Vec<usize> {
        let is_member =
            |o: &Object| o.group == group && !o.closed && matches!(o.kind, Kind::Work | Kind::Timer | Kind::Wait);
        (0..self.slots.len()).filter(|&i| self.slots[i].object.as_ref().is_some_and(is_member)).collect()
    }

    /// A group's timers and waits that did not fire yet are taken back (Windows does when the group is closed).
    pub(super) fn disarm(&mut self, slots: &[usize]) {
        for &i in slots {
            if let Some(o) = self.slots[i].object.as_mut().filter(|o| matches!(o.kind, Kind::Timer | Kind::Wait)) {
                (o.due, o.period, o.armed) = (0, 0, false);
                // nor armed again when a callback that is still running returns
                if let Some(old) = o.old.as_mut() {
                    old.again = None;
                }
            }
        }
    }

    /// Whether a timer is set or a wait is armed: someone must look at them even if no callback was ever queued.
    fn has_timed(&self) -> bool {
        let timed =
            |o: &Object| !o.closed && ((o.kind == Kind::Timer && o.due != 0) || (o.kind == Kind::Wait && o.armed));
        self.slots.iter().filter_map(|s| s.object.as_ref()).any(timed)
    }

    fn has_armed_wait(&self) -> bool {
        self.slots.iter().filter_map(|s| s.object.as_ref()).any(|o| o.kind == Kind::Wait && o.armed)
    }

    fn busy(&self) -> u32 {
        self.workers.iter().filter(|w| w.running.is_some()).count() as u32
    }

    /// Whether workers exist or can still be made (a wait for callbacks that nobody can run would last for ever).
    pub(super) fn can_run(&self) -> bool {
        self.spawned > 0
    }

    pub(super) fn set_event_on_return(&mut self, tid: u32, event: u64) {
        if let Some(worker) = self.workers.iter_mut().find(|w| w.tid == tid && w.running.is_some()) {
            worker.event = event;
        }
    }
}

/// What a worker does next.
enum Next {
    Run(Job, u64),
    Sleep(u32, Option<u64>),
    Stop,
}

impl Process {
    /// The word the workers sleep on; made when first needed.
    fn pool_word(&mut self) -> Option<&'static AtomicU32> {
        if self.winx.pool.signal == 0 {
            self.winx.pool.signal = self.heap_alloc(8);
        }
        let address = self.winx.pool.signal;
        (address != 0 && self.accessible(address, 4, true)).then(|| unsafe { &*(address as *const AtomicU32) })
    }

    pub(super) fn pool_signal_value(&mut self) -> Option<(u64, u32)> {
        let word = self.pool_word()?;
        Some((self.winx.pool.signal, word.load(Ordering::Acquire)))
    }

    /// Something changed: the workers and the waiters look again, and more workers are made if callbacks wait.
    pub(super) fn pool_kick(&mut self) {
        self.pool_spawn();
        if let Some(word) = self.pool_word() {
            word.fetch_add(1, Ordering::AcqRel);
            self.futex_wake(self.winx.pool.signal, u64::MAX);
        }
    }

    /// A worker thread, if the stub and the thread can be made.
    fn pool_spawn_one(&mut self) -> bool {
        if self.winx.pool.stub == 0 {
            match self.stub_for("TpWorker") {
                Ok(stub) => self.winx.pool.stub = stub,
                Err(_) => return false,
            }
        }
        if self.create_thread([WORKER_STACK, self.winx.pool.stub, 0, 0], 0) == 0 {
            return false;
        }
        self.winx.pool.spawned += 1;
        true
    }

    /// Starts workers while more callbacks wait than there are idle workers, and one for timers and waits.
    fn pool_spawn(&mut self) {
        let limit = if self.winx.pool.maximum == 0 { WORKER_LIMIT / 2 } else { self.winx.pool.maximum };
        while self.winx.pool.spawned < limit.min(WORKER_LIMIT) {
            let pool = &self.winx.pool;
            if pool.queue.len() as u32 <= pool.spawned - pool.busy().min(pool.spawned) {
                break;
            }
            if !self.pool_spawn_one() {
                return;
            }
        }
        // a timer or a wait needs a worker to look at it, with or without work items
        if self.winx.pool.spawned == 0 && self.winx.pool.has_timed() {
            self.pool_spawn_one();
        }
    }

    /// Queues the callbacks of the timers and waits that are due. The tick at which to look again, if there is one.
    /// Only the `poll`ing worker (one, the first idle) looks at the waits, every tick; the others sleep until a timer.
    fn pool_due(&mut self, poll: bool) -> Option<u64> {
        let now = cpu::ticks();
        let mut wake: Option<u64> = None;
        let mut jobs = Vec::new();
        let mut waits = Vec::new();
        for index in 0..self.winx.pool.slots.len() {
            let handle = self.winx.pool.handle(index);
            let Some(object) = self.winx.pool.slots[index].object.as_mut() else { continue };
            match object.kind {
                Kind::Timer if object.due != 0 && now >= object.due => {
                    let (due, period) = (object.due, object.period);
                    object.due = if period == 0 { 0 } else { due + ((now - due) / period + 1) * period };
                    let args = match object.old {
                        Some(_) => [object.context, 1, 0, 0],
                        None => [INSTANCE, object.context, handle, 0],
                    };
                    jobs.push(Job::new(Some(index), object.callback, args));
                }
                Kind::Wait if object.armed && poll => waits.push(index),
                _ => {}
            }
            if let Some(object) = self.winx.pool.slots[index].object.as_ref().filter(|o| o.kind == Kind::Timer) {
                if object.due != 0 {
                    wake = Some(wake.map_or(object.due, |w| w.min(object.due)));
                }
            }
        }
        for index in waits {
            let handle = self.winx.pool.handle(index);
            let Some(object) = self.winx.pool.slots[index].object.as_ref() else { continue };
            let (target, due, callback, context) = (object.target, object.due, object.callback, object.context);
            let result = match self.wait_for(&[target], false, 0) {
                r @ (0 | 0x80) => r,
                WAIT_TIMEOUT if due != 0 && now >= due => WAIT_TIMEOUT,
                WAIT_TIMEOUT => {
                    let next = if due != 0 { due.min(now + 1) } else { now + 1 };
                    wake = Some(wake.map_or(next, |w| w.min(next)));
                    continue;
                }
                _ => WAIT_FAILED,
            };
            let mut old = false;
            if let Some(object) = self.winx.pool.slots[index].object.as_mut() {
                object.armed = false;
                old = object.old.is_some();
            }
            if result != WAIT_FAILED {
                // the older callback is told only whether the time ran out
                let args = if old {
                    [context, u64::from(result == WAIT_TIMEOUT), 0, 0]
                } else {
                    [INSTANCE, context, handle, result]
                };
                jobs.push(Job::new(Some(index), callback, args));
            }
        }
        for job in jobs {
            self.winx.pool.enqueue(job);
        }
        wake
    }

    /// The step of a worker, under the lock: the callback it ran is over; what to do now.
    fn pool_next(&mut self, tid: u32) -> Next {
        let known = self.winx.pool.workers.iter().position(|w| w.tid == tid);
        let index = match known {
            Some(i) => i,
            // only as many threads as were made for it may take the part of a worker
            None if (self.winx.pool.workers.len() as u32) < self.winx.pool.spawned => {
                self.winx.pool.workers.push(Worker { tid, running: None, event: 0 });
                self.winx.pool.workers.len() - 1
            }
            None => return Next::Stop,
        };
        if let Some(slot) = self.winx.pool.workers[index].running.take() {
            let event = core::mem::take(&mut self.winx.pool.workers[index].event);
            let done = self.winx.pool.finished(slot);
            self.signal_event(event);
            self.signal_event(done);
            self.pool_kick();
        }
        let poll = self.winx.pool.workers.iter().find(|w| w.running.is_none()).is_some_and(|w| w.tid == tid);
        let wake = self.pool_due(poll);
        let Some((_, seen)) = self.pool_signal_value() else { return self.pool_retire(tid) };
        let Some(job) = self.winx.pool.queue.pop_front() else { return Next::Sleep(seen, wake) };
        self.winx.pool.workers[index].running = Some(job.slot);
        // the polling worker is busy now: another one takes over
        if poll && self.winx.pool.has_armed_wait() {
            self.pool_kick();
        }
        // the callback returns to the stub, which asks again; the thread's stack top is in its environment block
        let top = self.peek64(task::gs_base() + 8);
        let at = top.wrapping_sub(0x28);
        if top % 16 != 0 || self.copy_out(at, &self.winx.pool.stub.to_le_bytes()).is_err() {
            self.winx.pool.workers[index].running = None;
            self.winx.pool.finished(job.slot);
            return self.pool_retire(tid);
        }
        Next::Run(job, at)
    }

    /// A worker ends: its bookkeeping goes, the others look again (one may have to poll now).
    fn pool_retire(&mut self, tid: u32) -> Next {
        if let Some(i) = self.winx.pool.workers.iter().position(|w| w.tid == tid) {
            self.winx.pool.workers.remove(i);
            self.winx.pool.spawned = self.winx.pool.spawned.saturating_sub(1);
            // the others look again (one may have to poll now); no new worker is made here: a worker that fails or
            // is interrupted would be replaced by one that fails the same way, or in a process that is ending
            if let Some(word) = self.pool_word() {
                word.fetch_add(1, Ordering::AcqRel);
                self.futex_wake(self.winx.pool.signal, u64::MAX);
            }
        }
        Next::Stop
    }

    /// `TpWorker`: the thread's function. Runs without the process lock, which it takes around each step.
    pub(super) fn pool_worker(&mut self) -> Done {
        let tid = task::current_tid();
        loop {
            self.own.lock();
            let next = self.pool_next(tid);
            self.own.unlock();
            match next {
                Next::Run(job, rsp) => return Done::Enter(job.callback, rsp, job.args),
                Next::Stop => {
                    self.set_error(5);
                    return Done::Return(0);
                }
                Next::Sleep(seen, wake) => {
                    let address = self.winx.pool.signal;
                    let result = self.futex_wait_until(address, seen as u64, wake);
                    if result == EINTR || result == EFAULT || self.interrupted() {
                        self.own.lock();
                        self.pool_retire(tid);
                        self.own.unlock();
                        return Done::ThreadExit(0);
                    }
                }
            }
        }
    }

    /// Waits until the callbacks of the objects ended; `cancel` drops those that did not start. Without the lock.
    pub(super) fn pool_wait(&mut self, slots: &dyn Fn(&Pool) -> Vec<usize>, cancel: bool) {
        loop {
            self.own.lock();
            let list = slots(&self.winx.pool);
            if cancel && self.winx.pool.cancel_queued(&list) > 0 {
                self.pool_kick();
            }
            let pending = self.winx.pool.pending_of(&list);
            let seen = self.pool_signal_value();
            let runnable = self.winx.pool.can_run();
            self.own.unlock();
            let Some((address, seen)) = seen.filter(|_| pending != 0 && runnable) else { return };
            // not for ever at once: the workers may be busy for long, and a kill ends the wait
            if self.futex_wait_until(address, seen as u64, Some(cpu::ticks() + cpu::TIMER_HZ)) == EINTR
                || self.interrupted()
            {
                return;
            }
        }
    }
}
