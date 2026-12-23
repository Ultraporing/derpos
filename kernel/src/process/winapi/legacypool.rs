//! The older thread pool functions (`threadpoollegacyapiset.h`): timer queue timers and registered waits. They are
//! timer and wait objects of the pool (`pool.rs`) whose callbacks get (context, fired) instead of an instance.

use super::pool::{Kind, Object, Old};
use super::sync::{EVENT_AUTO, EVENT_MANUAL, MUTEX, STATE};
use super::*;

const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const IO_PENDING: u32 = 997;
/// The completion event that asks to wait for the callbacks: INVALID_HANDLE_VALUE.
const WAIT_FOR_THEM: u64 = u64::MAX;
const EXECUTE_ONLY_ONCE: u64 = 0x8;

impl Process {
    /// `CreateTimerQueueTimer(&timer, queue, callback, parameter, due, period, flags)`.
    fn queue_timer(&mut self, [out, queue, callback, context]: [u64; 4], due: u64, period: u64) -> bool {
        if queue != 0 && self.winx.pool.find(queue, Kind::Group).is_none() {
            self.set_error(INVALID_HANDLE);
            return false;
        }
        if !self.accessible(out, 8, true) || !self.accessible(callback, 1, false) {
            self.set_error(INVALID_PARAMETER);
            return false;
        }
        let mut timer = Object::new(Kind::Timer, callback, context, queue);
        timer.old = Some(Old::default());
        (timer.due, timer.period) = timer_times(due, period);
        let handle = self.pool_add(timer);
        if handle != 0 {
            self.store_qword(out, handle);
            self.pool_kick();
        }
        handle != 0
    }

    /// `RegisterWaitForSingleObject(&wait, object, callback, context, milliseconds, flags)`.
    fn register_wait(&mut self, [out, target, callback, context]: [u64; 4], timeout: u64, flags: u64) -> bool {
        // a mutex belongs to the thread that took it: no worker takes it for the program
        if !self.accessible(out, 8, true) || !self.accessible(callback, 1, false) || target == 0 {
            self.set_error(INVALID_PARAMETER);
            return false;
        }
        if self.object_kind(target) == Some(MUTEX) {
            self.set_error(INVALID_HANDLE);
            return false;
        }
        let mut wait = Object::new(Kind::Wait, callback, context, 0);
        let again = (flags & EXECUTE_ONLY_ONCE == 0).then_some(timeout & 0xFFFF_FFFF);
        wait.old = Some(Old { again, done: 0 });
        (wait.armed, wait.target, wait.due) = (true, target, deadline_in(timeout).unwrap_or(0));
        let handle = self.pool_add(wait);
        if handle != 0 {
            self.store_qword(out, handle);
            self.pool_kick();
        }
        handle != 0
    }

    /// The end of a timer or wait. `completion`: an event to set when its callbacks ended, `WAIT_FOR_THEM` to wait
    /// here, 0 for neither. Runs without the process lock, as it may wait.
    fn end_old(&mut self, handle: u64, kind: Kind, completion: u64) -> bool {
        self.own.lock();
        let Some(index) = self.winx.pool.find(handle, kind).filter(|_| self.winx.pool.is_old(handle, kind)) else {
            self.own.unlock();
            self.set_error(INVALID_HANDLE);
            return false;
        };
        self.winx.pool.disarm(&[index]);
        if completion == WAIT_FOR_THEM {
            self.own.unlock();
            self.pool_wait(&|pool| pool.find(handle, kind).into_iter().collect(), true);
            self.own.lock();
        }
        let pending = self.winx.pool.pending_of(&[index]) != 0;
        if let Some(object) = self.winx.pool.object(handle, kind) {
            if let Some(old) = object.old.as_mut().filter(|_| pending && completion != WAIT_FOR_THEM) {
                old.done = completion;
            }
            self.winx.pool.close(index);
        }
        if !pending && completion != 0 && completion != WAIT_FOR_THEM {
            self.signal_event(completion);
        }
        self.pool_kick();
        self.own.unlock();
        if pending && completion != WAIT_FOR_THEM {
            self.set_error(IO_PENDING);
            return false;
        }
        true
    }

    /// Sets an event the program named; anything else is left alone.
    pub(super) fn signal_event(&mut self, event: u64) {
        if matches!(self.object_kind(event), Some(EVENT_MANUAL | EVENT_AUTO)) {
            self.word(event, STATE).store(1, Ordering::Release);
            self.futex_wake(event, u64::MAX);
        }
    }

    /// `DeleteTimerQueue(Ex)`: the timers of the queue end, then the queue. Without the process lock.
    fn delete_queue(&mut self, queue: u64, completion: u64) -> bool {
        self.own.lock();
        if self.winx.pool.find(queue, Kind::Group).is_none() {
            self.own.unlock();
            self.set_error(INVALID_HANDLE);
            return false;
        }
        let members = self.winx.pool.members(queue);
        self.winx.pool.disarm(&members);
        self.own.unlock();
        if completion == WAIT_FOR_THEM {
            self.pool_wait(&|pool| pool.members(queue), true);
        }
        self.own.lock();
        for index in self.winx.pool.members(queue) {
            self.winx.pool.close(index);
        }
        if let Some(index) = self.winx.pool.find(queue, Kind::Group) {
            self.winx.pool.close(index);
        }
        if completion != 0 && completion != WAIT_FOR_THEM {
            self.signal_event(completion);
        }
        self.pool_kick();
        self.own.unlock();
        true
    }
}

/// When a queue timer fires first (never 0, which means "not set") and how often after that.
fn timer_times(due: u64, period: u64) -> (u64, u64) {
    let due = deadline_in((due & 0xFFFF_FFFF).min(0xFFFF_FFFE)).unwrap_or(1).max(1);
    (due, super::timers::period_ticks(period & 0xFFFF_FFFF))
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let boolean = |ok: bool| Done::Return(ok as u64);
    match name {
        "CreateTimerQueue" => Done::Return(p.pool_add(Object::new(Kind::Group, 0, 0, 0))),
        "CreateTimerQueueTimer" => {
            let (due, period) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            boolean(p.queue_timer(a, due, period))
        }
        // ChangeTimerQueueTimer(queue, timer, due, period)
        "ChangeTimerQueueTimer" => {
            let times = timer_times(a[2], a[3]);
            let changed = p.winx.pool.is_old(a[1], Kind::Timer);
            if let Some(timer) = p.winx.pool.object(a[1], Kind::Timer).filter(|_| changed) {
                (timer.due, timer.period) = times;
                p.pool_kick();
            } else {
                p.set_error(INVALID_HANDLE);
            }
            boolean(changed)
        }
        // DeleteTimerQueueTimer(queue, timer, completion event)
        "DeleteTimerQueueTimer" => boolean(p.end_old(a[1], Kind::Timer, a[2])),
        "DeleteTimerQueue" => boolean(p.delete_queue(a[0], 0)),
        "DeleteTimerQueueEx" => boolean(p.delete_queue(a[0], a[1])),
        "RegisterWaitForSingleObject" => {
            let (timeout, flags) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            boolean(p.register_wait(a, timeout, flags))
        }
        "UnregisterWait" => boolean(p.end_old(a[0], Kind::Wait, 0)),
        "UnregisterWaitEx" => boolean(p.end_old(a[0], Kind::Wait, a[1])),
        _ => Done::Next,
    }
}
