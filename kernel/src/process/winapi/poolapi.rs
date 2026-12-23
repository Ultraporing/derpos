//! The thread pool functions of Windows (`threadpoolapiset.h`); the machinery is in `pool.rs`.
//!
//! Not supported: private pools run apart from the default one (every pool's callbacks run on the same workers, and
//! the highest `SetThreadpoolThreadMaximum` counts for all), cleanup group cancel callbacks. The older functions are in
//! `legacypool.rs`.

use super::pool::{INSTANCE, Job, Kind, Object};
use super::sync::MUTEX;
use super::timers::{due_ticks, period_ticks};
use super::*;

/// Where `TP_CALLBACK_ENVIRON` keeps the cleanup group.
const ENV_CLEANUP_GROUP: u64 = 0x10;
const ENV_SIZE: u64 = 0x38;

impl Process {
    /// The cleanup group an object of the program is made for: the one named in its environment, if it is one.
    fn pool_group_of(&mut self, environment: u64) -> u64 {
        if environment == 0 || !self.accessible(environment, ENV_SIZE, false) {
            return 0;
        }
        let group = self.peek64(environment + ENV_CLEANUP_GROUP);
        if self.winx.pool.find(group, Kind::Group).is_some() { group } else { 0 }
    }

    fn pool_create(&mut self, kind: Kind, [callback, context, environment]: [u64; 3]) -> u64 {
        if !self.accessible(callback, 1, false) {
            self.set_error(87);
            return 0;
        }
        let group = self.pool_group_of(environment);
        self.pool_add(Object::new(kind, callback, context, group))
    }

    pub(super) fn pool_add(&mut self, object: Object) -> u64 {
        match self.winx.pool.add(object) {
            Some(handle) => {
                self.set_error(0);
                handle
            }
            None => {
                self.set_error(8);
                0
            }
        }
    }

    /// Queues a callback of an object or without one.
    fn pool_submit(&mut self, job: Job) -> bool {
        let queued = self.winx.pool.enqueue(job);
        self.set_error(if queued { 0 } else { 8 });
        self.pool_kick();
        queued
    }

    fn pool_close(&mut self, handle: u64, kind: Kind) {
        if let Some(index) = self.winx.pool.find(handle, kind) {
            self.winx.pool.close(index);
            self.pool_kick();
        }
    }

    fn pool_set_timer(&mut self, [handle, due, period]: [u64; 3]) -> bool {
        if due != 0 && !self.accessible(due, 8, false) {
            self.set_error(87);
            return false;
        }
        let at = if due == 0 { 0 } else { due_ticks(self.peek64(due) as i64) };
        let Some(timer) = self.winx.pool.object(handle, Kind::Timer) else {
            self.set_error(6);
            return false;
        };
        (timer.due, timer.period) = (at, period_ticks(period & 0xFFFF_FFFF));
        self.pool_kick();
        true
    }

    fn pool_set_wait(&mut self, [handle, target, timeout]: [u64; 3]) -> bool {
        if timeout != 0 && !self.accessible(timeout, 8, false) {
            self.set_error(87);
            return false;
        }
        // a mutex belongs to the thread that took it: no worker takes it for the program
        let arm = target != 0 && self.object_kind(target) != Some(MUTEX);
        let due = if timeout == 0 { 0 } else { due_ticks(self.peek64(timeout) as i64) };
        let Some(wait) = self.winx.pool.object(handle, Kind::Wait) else {
            self.set_error(6);
            return false;
        };
        (wait.armed, wait.target, wait.due) = (arm, target, due);
        self.pool_kick();
        true
    }

    /// Whether the handle is an open object of this kind; takes the lock, for the functions that run without it.
    fn pool_has(&mut self, handle: u64, kind: Kind) -> bool {
        self.own.lock();
        let found = self.winx.pool.find(handle, kind).is_some();
        self.own.unlock();
        found
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let boolean = |ok: bool| Done::Return(ok as u64);
    let none = Done::Return(0);
    match name {
        "CreateThreadpoolWork" => Done::Return(p.pool_create(Kind::Work, [a[0], a[1], a[2]])),
        "CreateThreadpoolTimer" => Done::Return(p.pool_create(Kind::Timer, [a[0], a[1], a[2]])),
        "CreateThreadpoolWait" => Done::Return(p.pool_create(Kind::Wait, [a[0], a[1], a[2]])),
        "CreateThreadpoolCleanupGroup" => Done::Return(p.pool_add(Object::new(Kind::Group, 0, 0, 0))),
        "CreateThreadpool" => Done::Return(p.pool_add(Object::new(Kind::Pool, 0, 0, 0))),
        "CloseThreadpoolWork" => {
            p.pool_close(a[0], Kind::Work);
            none
        }
        "CloseThreadpoolTimer" => {
            p.pool_close(a[0], Kind::Timer);
            none
        }
        "CloseThreadpoolWait" => {
            p.pool_close(a[0], Kind::Wait);
            none
        }
        "CloseThreadpoolCleanupGroup" => {
            p.pool_close(a[0], Kind::Group);
            none
        }
        "CloseThreadpool" => {
            p.pool_close(a[0], Kind::Pool);
            none
        }
        "SubmitThreadpoolWork" => {
            if let Some(work) = p.winx.pool.object(a[0], Kind::Work).map(|w| (w.callback, w.context)) {
                let slot = p.winx.pool.find(a[0], Kind::Work);
                p.pool_submit(Job::new(slot, work.0, [INSTANCE, work.1, a[0], 0]));
            }
            none
        }
        // TrySubmitThreadpoolCallback(callback, context, environment)
        "TrySubmitThreadpoolCallback" => {
            if !p.accessible(a[0], 1, false) {
                p.set_error(87);
                return boolean(false);
            }
            boolean(p.pool_submit(Job::new(None, a[0], [INSTANCE, a[1], 0, 0])))
        }
        // QueueUserWorkItem(function, context, flags): the function gets the context only
        "QueueUserWorkItem" => {
            if !p.accessible(a[0], 1, false) {
                p.set_error(87);
                return boolean(false);
            }
            boolean(p.pool_submit(Job::new(None, a[0], [a[1], 0, 0, 0])))
        }
        // SetThreadpoolTimer(timer, &due, period, window length); the Ex form answers whether it worked
        "SetThreadpoolTimer" | "SetThreadpoolTimerEx" => {
            let ok = p.pool_set_timer([a[0], a[1], a[2]]);
            if name == "SetThreadpoolTimer" { none } else { boolean(ok) }
        }
        "IsThreadpoolTimerSet" => boolean(p.winx.pool.object(a[0], Kind::Timer).is_some_and(|t| t.due != 0)),
        // SetThreadpoolWait(wait, handle, &timeout)
        "SetThreadpoolWait" | "SetThreadpoolWaitEx" => {
            let ok = p.pool_set_wait([a[0], a[1], a[2]]);
            if name == "SetThreadpoolWait" { none } else { boolean(ok) }
        }
        "SetThreadpoolThreadMaximum" => {
            if p.winx.pool.find(a[0], Kind::Pool).is_some() {
                p.winx.pool.maximum = (a[1] as u32).max(1);
            }
            none
        }
        "SetThreadpoolThreadMinimum" => boolean(p.winx.pool.find(a[0], Kind::Pool).is_some()),
        // WaitForThreadpoolWorkCallbacks(object, cancel pending callbacks)
        "WaitForThreadpoolWorkCallbacks" | "WaitForThreadpoolTimerCallbacks" | "WaitForThreadpoolWaitCallbacks" => {
            let kind = match name {
                "WaitForThreadpoolWorkCallbacks" => Kind::Work,
                "WaitForThreadpoolTimerCallbacks" => Kind::Timer,
                _ => Kind::Wait,
            };
            let cancel = a[1] as u32 != 0;
            if cancel {
                // what did not fire yet is taken back with the callbacks that did not start
                p.own.lock();
                let list: Vec<usize> = p.winx.pool.find(a[0], kind).into_iter().collect();
                p.winx.pool.disarm(&list);
                p.own.unlock();
            }
            p.pool_wait(&|pool| pool.find(a[0], kind).into_iter().collect(), cancel);
            none
        }
        // CloseThreadpoolCleanupGroupMembers(group, cancel pending callbacks, context): ends the objects of the group
        "CloseThreadpoolCleanupGroupMembers" => {
            if !p.pool_has(a[0], Kind::Group) {
                return none;
            }
            // the timers and waits that did not fire yet are cancelled before the callbacks are waited for
            p.own.lock();
            let members = p.winx.pool.members(a[0]);
            p.winx.pool.disarm(&members);
            p.own.unlock();
            p.pool_wait(&|pool| pool.members(a[0]), a[1] as u32 != 0);
            p.own.lock();
            for index in p.winx.pool.members(a[0]) {
                p.winx.pool.close(index);
            }
            p.pool_kick();
            p.own.unlock();
            none
        }
        "TpWorker" => p.pool_worker(),
        // the instance is the worker's: it is found by the calling thread
        "SetEventWhenCallbackReturns" => {
            p.winx.pool.set_event_on_return(task::current_tid(), a[1]);
            none
        }
        "DisassociateCurrentThreadFromCallback" => none,
        "CallbackMayRunLong" => boolean(true),
        _ => Done::Next,
    }
}
