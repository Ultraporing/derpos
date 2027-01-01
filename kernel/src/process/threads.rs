//! Threads and futexes.

use super::*;
use crate::sync::Guard;

impl Process {
    /// Lets the other threads of the program run for a moment.
    pub(super) fn sleep_unlocked(&self, key: usize) {
        self.own.unlock();
        task::wait(key, 1);
        self.own.lock();
    }

    /// What a futex at `address` is. It is the program's address, but for a shared one (no FUTEX_PRIVATE_FLAG) in
    /// shared memory (a memfd, a driver's buffer): there it is that memory, so that a fork's two programs meet. The
    /// memory then comes with the key and is held while somebody waits, so that its frames are not used again for
    /// something else whose wakes the old waiter would take. (The program's own memory is copied by fork: nobody
    /// else can mean it, as on Linux.)
    fn futex_key(&mut self, address: u64, shared: bool) -> Option<(Key, Option<devmap::Pin>)> {
        let private = (Key { process: self.id, address }, None);
        if !shared || !self.mapped(address & !(PAGE - 1)).is_some_and(|entry| entry & DEVICE != 0) {
            return Some(private);
        }
        let pin = self.pin_of(address)?;
        // only names the memory: nothing is read through it
        let entry = self.access(address & !(PAGE - 1), false)?;
        let at = phys::phys_to_virt((entry & ADDRESS) + address % PAGE);
        Some((Key { process: 0, address: at }, Some(pin)))
    }

    /// Wakes up to `count` threads of the program waiting at `address` (a private futex).
    pub(super) fn futex_wake(&self, address: u64, count: u64) -> i64 {
        wake_at(Key { process: self.id, address }, count)
    }

    pub(super) fn futex_wake_as(&mut self, address: u64, count: u64, shared: bool) -> i64 {
        if address % 4 != 0 {
            return EINVAL;
        }
        let Some((key, _memory)) = self.futex_key(address, shared) else { return EFAULT };
        wake_at(key, count)
    }

    /// FUTEX_REQUEUE and FUTEX_CMP_REQUEUE (musl's condition variables use them): wakes up to `wake` threads at
    /// `address` and moves up to `requeue` more to wait at `target`, so that a broadcast does not wake them all for one
    /// lock. With `expected`, only while the word at `address` has that value. The answer counts the woken, and for
    /// the comparing form the moved too.
    pub(super) fn futex_requeue(
        &mut self,
        address: u64,
        wake: u64,
        requeue: u64,
        target: u64,
        expected: Option<u32>,
        shared: bool,
    ) -> i64 {
        if address % 4 != 0 || target % 4 != 0 {
            return EINVAL;
        }
        if !self.accessible(address, 4, false) || !self.accessible(target, 4, false) {
            return EFAULT;
        }
        if wake > i32::MAX as u64 || requeue > i32::MAX as u64 {
            return EINVAL;
        }
        let (Some((from, _)), Some((to, memory))) = (self.futex_key(address, shared), self.futex_key(target, shared))
        else {
            return EFAULT;
        };
        let (mut woken, mut moved) = (0, 0);
        let mut let_go = Vec::new(); // dropped after the lock
        {
            // under one lock with the comparison, as for a wait
            let mut waiters = match expected {
                Some(expected) => match self.lock_compared(address, expected) {
                    Ok(waiters) => waiters,
                    Err(error) => return error,
                },
                None => FUTEX.lock(),
            };
            for waiter in waiters.iter_mut().filter(|w| w.key == from && !w.woken) {
                if woken < wake {
                    waiter.woken = true;
                    woken += 1;
                } else if moved < requeue {
                    waiter.key = to;
                    let_go.push(core::mem::replace(&mut waiter.memory, memory.clone()));
                    moved += 1;
                } else {
                    break;
                }
            }
        }
        // the moved ones too: they look up where they wait now and sleep there, where the next wake finds them
        if woken > 0 || moved > 0 {
            task::wake(from.address as usize);
        }
        (woken + if expected.is_some() { moved } else { 0 }) as i64
    }

    /// The lock of the waiters, taken with the word at `address` seen to hold `expected`. A driver's page may be gone
    /// by then, and cannot be asked for under a spin lock: then it is faulted in again first.
    fn lock_compared(&mut self, address: u64, expected: u32) -> Result<Guard<'static, Vec<Waiter>>, i64> {
        loop {
            let waiters = FUTEX.lock();
            match usercopy::UserU32::at(address).try_load(Ordering::Relaxed) {
                Some(value) if value == expected => return Ok(waiters),
                Some(_) => return Err(EAGAIN),
                None => drop(waiters),
            }
            if !self.accessible(address, 4, false) {
                return Err(EFAULT);
            }
            if self.interrupted() {
                return Err(EINTR);
            }
        }
    }

    /// futex wait: sleeps while the word at `address` still has the value `expected`.
    /// `timeout` is a user pointer to a timespec or 0; `absolute` says what it means.
    pub(super) fn futex_wait(
        &mut self,
        address: u64,
        expected: u64,
        timeout: u64,
        absolute: bool,
        realtime: bool,
        shared: bool,
    ) -> i64 {
        if address % 4 != 0 || !self.accessible(address, 4, false) {
            return EFAULT;
        }
        if usercopy::UserU32::at(address).try_load(Ordering::Relaxed).is_some_and(|v| v != expected as u32) {
            return EAGAIN;
        }
        let mut deadline = None;
        if timeout != 0 {
            if !self.accessible(timeout, 16, false) {
                return EFAULT;
            }
            let [seconds, nanoseconds] = usercopy::read::<[u64; 2]>(timeout);
            deadline = Some(futex_deadline(seconds, nanoseconds, absolute, realtime));
        }
        self.futex_wait_as(address, expected, deadline, shared)
    }

    /// The waiting of `futex_wait`; `deadline` is a time in ticks.
    pub(super) fn futex_wait_until(&mut self, address: u64, expected: u64, deadline: Option<u64>) -> i64 {
        self.futex_wait_as(address, expected, deadline, false)
    }

    pub(super) fn futex_wait_as(&mut self, address: u64, expected: u64, deadline: Option<u64>, shared: bool) -> i64 {
        if address % 4 != 0 || !self.accessible(address, 4, false) {
            return EFAULT;
        }
        let Some((key, memory)) = self.futex_key(address, shared) else { return EFAULT };
        static TICKET: AtomicU32 = AtomicU32::new(1);
        let ticket = TICKET.fetch_add(1, Ordering::Relaxed) as u64;
        {
            // the value is compared and the waiter entered under the lock `futex_wake` takes: a thread that changes
            // the word and wakes in between would otherwise find no waiter, and this one would wait for good (#73)
            let mut waiters = match self.lock_compared(address, expected as u32) {
                Ok(waiters) => waiters,
                Err(error) => return error,
            };
            waiters.push(Waiter { key, ticket, woken: false, memory });
        }
        let deadline = deadline.map(|d| self.left_over().unwrap_or(d));
        let mut spins = 0;
        let mut channel = key.address as usize;
        let result = loop {
            if spins < 50 {
                spins += 1;
                task::yield_now();
            } else {
                task::wait(channel, 1);
            }
            // a requeue may have moved this waiter
            let found = FUTEX.lock().iter().find(|w| w.ticket == ticket).map(|w| (w.woken, w.key.address as usize));
            match found {
                Some((false, at)) => channel = at,
                _ => break 0,
            }
            if self.interrupted() {
                if let Some(until) = deadline {
                    self.keep_wait(until);
                }
                break EINTR;
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                break ETIMEDOUT;
            }
        };
        let gone = {
            let mut waiters = FUTEX.lock();
            waiters.iter().position(|w| w.ticket == ticket).map(|i| waiters.remove(i))
        };
        drop(gone); // its memory may go now: not under the lock
        result
    }

    /// The running thread ends. The last one decides the exit code; exit_group ends all.
    pub(super) fn thread_exit(&mut self, group: bool, code: i32) {
        // before this thread is counted out: a last thread that ends meanwhile must not put its own code over it
        if group {
            self.own.exit_code.store(code, Ordering::Release);
            self.own.exiting.store(true, Ordering::Release);
        }
        let last = self.own.live.fetch_sub(1, Ordering::AcqRel) == 1;
        if last {
            self.jobs_end(); // "kill on close": the handles close with the program, however it ends
            self.flush_mappings(); // whatever the end of the program was: a return, a fault, a kill
            crate::gui::native::close_all(self.id as u32);
            self.winx.end_sound();
            // the other end of a pipe must see the close
            self.files.clear();
            self.stdio = [None, None, None];
            self.end_mm(); // before any frame is used again
            self.drop_devices();
        }
        if last && !self.own.exiting.load(Ordering::Acquire) {
            self.own.exit_code.store(code, Ordering::Release);
        }
        if last {
            self.own.ended.store(true, Ordering::Release);
            self.tell_parent();
            task::wake(key(&self.shared.family)); // wait4
        }
        if self.own.traced.load(Ordering::Acquire) != 0 || !self.shared.trace.lock().is_empty() {
            let program = group || self.own.exiting.load(Ordering::Acquire);
            let code = if program { self.own.exit_code.load(Ordering::Acquire) } else { code };
            trace::thread_gone(self, last, code);
        }
        // a thread that waits for this one (pthread_join) listens here
        let address = task::clear_tid();
        if address != 0 && self.accessible(address, 4, true) {
            usercopy::write(address, 0u32);
            // a waiter may have said private or not (musl waits for its thread list without the flag)
            self.futex_wake(address, u64::MAX);
            self.futex_wake_as(address, u64::MAX, true);
        }
    }

    /// clone for a new thread of this program.
    pub(super) fn spawn_thread(
        &mut self,
        frame: &Frame,
        flags: u64,
        stack: u64,
        parent_tid: u64,
        child_tid: u64,
        tls: u64,
    ) -> i64 {
        const NEEDED: u64 = 0x100 | 0x10000; // CLONE_VM | CLONE_THREAD: no fork yet
        if flags & NEEDED != NEEDED {
            return ENOSYS;
        }
        if !(BASE..END).contains(&stack) {
            return EINVAL;
        }
        let room = crate::limits::thread_room(self.own.live.load(Ordering::Acquire));
        let Some(slot) = room.then(task::reserve).flatten() else { return EAGAIN };
        let tls = if flags & 0x80000 != 0 { tls } else { task::fs_base() };
        if tls >= END {
            return EINVAL; // it goes into a CPU register that faults on such a value
        }
        let clear = if flags & 0x200000 != 0 { child_tid } else { 0 };
        let pointer = self as *mut Process as usize;
        // counted before the thread can run: one that ends at once must not take the count below its start
        self.own.live.fetch_add(1, Ordering::AcqRel);
        let mut first = frame.thread_copy(stack);
        let born = trace::birth(self, &mut first, frame);
        let (handle, tid) = task::spawn_thread(slot, first, self.root, pointer, tls, clear);
        self.own.targets.add(tid, handle.clone());
        trace::adopt(self, born, tid, self.id, self.own.clone());
        self.own.threads.lock().push(handle);
        for (flag, address) in [(0x100000, parent_tid), (0x1000000, child_tid)] {
            if flags & flag != 0 && address % 4 == 0 && self.accessible(address, 4, true) {
                usercopy::write(address, tid);
            }
        }
        tid as i64
    }
}

/// The time in ticks at which a futex wait with this timeout ends; `absolute` and `realtime` say what it means.
pub(super) fn futex_deadline(seconds: u64, nanoseconds: u64, absolute: bool, realtime: bool) -> u64 {
    let ticks = seconds.min(1 << 30).saturating_mul(cpu::TIMER_HZ)
        + nanoseconds.min(999_999_999) / (1_000_000_000 / cpu::TIMER_HZ);
    if !absolute {
        cpu::ticks() + ticks
    } else if realtime {
        cpu::ticks() + ticks.saturating_sub(crate::clock::unix_time().saturating_mul(cpu::TIMER_HZ))
    } else {
        ticks
    }
}

/// What a futex waits at. `process` 0: a shared one, `address` then names the memory, not the program's address.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    process: u32,
    address: u64,
}

fn wake_at(key: Key, count: u64) -> i64 {
    let mut woken = 0;
    for waiter in FUTEX.lock().iter_mut().filter(|w| w.key == key && !w.woken) {
        if woken >= count {
            break;
        }
        waiter.woken = true;
        woken += 1;
    }
    if woken > 0 {
        task::wake(key.address as usize);
    }
    woken as i64
}

/// Threads waiting in `futex`.
struct Waiter {
    key: Key,
    ticket: u64,
    woken: bool,
    /// The shared memory the key names.
    memory: Option<devmap::Pin>,
}

static FUTEX: Lock<Vec<Waiter>> = Lock::new(Vec::new());
