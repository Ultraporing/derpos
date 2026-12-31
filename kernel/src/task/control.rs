//! What of a user thread others may reach: suspension, its registers while it is stopped, debug registers and
//! performance counters. A suspended thread is stopped where its user registers are all saved: the scheduler parks it
//! instead of letting it go back to user mode (a system call of it goes on until then). Its registers then are the
//! user frame (the saved one, or the one at the top of its kernel stack while it is in a system call) and its XSAVE
//! area.

use super::debug::DebugRegs;
use super::perf::Events;
use super::rq::{HINTS, RQ, Rq, with_local};
use super::thread::{State, Thread};
use super::vector::VectorState;
use super::{sleep_us, wake};
use crate::cpu::{self, Frame};
use crate::sync::Lock;
use alloc::boxed::Box;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering, fence};

/// As Windows counts (MAXIMUM_SUSPEND_COUNT).
const MOST: u32 = 127;
/// How long a parked thread sleeps before it looks whether its program ends.
const LOOK_AGAIN_TICKS: u64 = 5;

type Doom = Box<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
pub struct Control {
    pub(super) debug: DebugRegs,
    pub(super) events: Lock<Events>,
    suspend: AtomicU32,
    /// Stops of the kernel's own, for a moment: apart, so that a program's `ResumeThread` cannot take one away.
    held: AtomicU32,
    /// Says that the program ends: a suspended thread then goes, without running another instruction.
    doom: Lock<Option<Doom>>,
    thread: AtomicPtr<Thread>,
    gone: AtomicBool,
    /// Registers set while the thread was in a system call, and which of them (`forced.rs`).
    pub(super) forced: Lock<Option<(Frame, u32)>>,
}

/// The threads by process, thread id and thread object (0: none).
static THREADS: Lock<Vec<(usize, u32, u64, Weak<Control>)>> = Lock::new(Vec::new());

pub(super) fn register(process: usize, tid: u32, object: u64, control: &Arc<Control>) {
    let mut threads = THREADS.lock();
    // an object is used again only after its thread has ended. Threads of a Linux program may all name one word
    // (musl's `set_tid_address`): the ones that run stay.
    let ended = |t: &(usize, u32, u64, Weak<Control>)| t.3.upgrade().is_none_or(|c| c.gone.load(Ordering::Acquire));
    threads.retain(|t| {
        t.3.strong_count() != 0 && t.1 != tid && (object == 0 || (t.0, t.2) != (process, object) || !ended(t))
    });
    threads.push((process, tid, object, Arc::downgrade(control)));
}

/// The thread of `control` has the id `tid` now; whoever had it is gone.
pub(super) fn rename(tid: u32, control: &Arc<Control>) {
    let mut threads = THREADS.lock();
    threads.retain(|t| t.1 != tid);
    for t in threads.iter_mut().filter(|t| core::ptr::eq(t.3.as_ptr(), Arc::as_ptr(control))) {
        t.1 = tid;
    }
}

fn find(matches: impl Fn(usize, u32, u64) -> bool) -> Option<Arc<Control>> {
    let found = THREADS.lock().iter().find(|t| matches(t.0, t.1, t.2)).map(|t| t.3.clone());
    found.and_then(|control| control.upgrade())
}

/// The running thread (`object` None) or the thread of this process with that thread object.
pub fn control(object: Option<u64>) -> Option<Arc<Control>> {
    let Some(object) = object.filter(|&o| o != 0) else {
        // SAFETY: the running thread of this CPU, whose queue is locked
        return with_local(|rq, _| unsafe { (*rq.current).user.as_deref().map(|u| u.control.clone()) }).flatten();
    };
    let process = super::current_process();
    find(|p, _, o| (p, o) == (process, object))
}

/// The thread with this id, of any program: the caller checks that it may.
pub fn control_of_tid(tid: u32) -> Option<Arc<Control>> {
    find(|_, t, _| t == tid)
}

fn key(control: &Control) -> usize {
    control as *const Control as usize
}

impl Control {
    pub(super) fn attach(&self, thread: *mut Thread) {
        self.thread.store(thread, Ordering::Release);
    }

    /// The thread has ended.
    pub(super) fn end(&self) {
        self.gone.store(true, Ordering::Release);
        self.drop_forced();
    }

    /// Starts suspended (CREATE_SUSPENDED); only before the thread runs.
    pub(super) fn start_suspended(&self, doom: Doom) {
        *self.doom.lock() = Some(doom);
        self.suspend.store(1, Ordering::Release);
    }

    pub fn is_current(&self) -> bool {
        // SAFETY: as in `control`
        let own = |rq: &mut Rq, _| unsafe { (*rq.current).user.as_deref().map(|u| key(&u.control)) };
        with_local(own).flatten() == Some(key(self))
    }

    fn stops(&self) -> bool {
        self.suspend.load(Ordering::Acquire) != 0 || self.held.load(Ordering::Acquire) != 0
    }

    fn add(&self) -> Option<u32> {
        let up = |n: u32| (n < MOST).then_some(n + 1);
        self.suspend.try_update(Ordering::AcqRel, Ordering::Acquire, up).ok()
    }

    /// Suspends the thread once more and returns the count it had; None at the limit or if it has ended. Returns when
    /// the thread runs no instruction of its own any more (the caller itself: when its system call returns).
    pub fn suspend(&self, doom: impl Fn() -> bool + Send + Sync + 'static) -> Option<u32> {
        if self.gone.load(Ordering::Acquire) {
            return None;
        }
        let doom: Doom = Box::new(doom);
        let old = core::mem::replace(&mut *self.doom.lock(), Some(doom));
        drop(old); // outside the lock
        let before = self.add()?;
        if !self.is_current() {
            self.stopped(|_, _| ((), 0));
        }
        Some(before)
    }

    /// Returns the count it had; a thread that reaches 0 goes on.
    pub fn resume(&self) -> u32 {
        let down = |n: u32| n.checked_sub(1);
        let before = self.suspend.try_update(Ordering::AcqRel, Ordering::Acquire, down).unwrap_or(0);
        if before == 1 {
            wake(key(self));
        }
        before
    }

    /// Is the thread the one whose counted switches the program sees? Not while the kernel stops it for itself.
    pub(super) fn held_by_kernel(&self) -> bool {
        self.held.load(Ordering::Acquire) != 0
    }

    /// Runs `act` on the user registers of another thread while it is off its CPU; None if it has ended.
    fn stopped<R>(&self, mut act: impl FnMut(&mut Frame, &mut VectorState) -> (R, u32)) -> Option<R> {
        loop {
            if self.gone.load(Ordering::Acquire) {
                return None;
            }
            let thread = self.thread.load(Ordering::Acquire);
            if thread.is_null() {
                return None;
            }
            // SAFETY: threads live forever; `home` is checked again under the lock it names
            let home = unsafe { core::ptr::read_volatile(&raw const (*thread).home) };
            let done = {
                let _queue = RQ[home].0.lock();
                // SAFETY: the lock of the thread's CPU is held, and it names this thread still
                let t = unsafe { &mut *thread };
                if t.home != home || t.on_cpu.load(Ordering::Acquire) != 0 || self.gone.load(Ordering::Acquire) {
                    None
                } else {
                    let (frame, in_call) = user_frame(t);
                    t.user.as_deref_mut().map(|user| match in_call {
                        // SAFETY: the user frame of a thread that is off its CPU
                        true => self.waiting_frame(unsafe { &*frame }, |seen| act(seen, &mut user.fpu)),
                        // SAFETY: as above
                        false => {
                            let frame = unsafe { &mut *frame };
                            let (result, set) = act(frame, &mut user.fpu);
                            // parked on its way out of a system call: `sysret` would overwrite a set rcx and r11
                            if set != 0 && frame.vector == cpu::SYSCALL_MARK as u64 {
                                frame.vector = 0x81; // `iretq`
                            }
                            result
                        }
                    })
                }
            };
            if done.is_some() {
                return done;
            }
            cpu::reschedule(HINTS[home].apic.load(Ordering::Relaxed));
            sleep_us(20);
        }
    }

    /// Runs `act` on the user registers of the thread, which holds still meanwhile: the running thread's own, or
    /// another one's, stopped for this. `act` runs under a scheduler lock with interrupts off: it must not touch a
    /// program's memory or allocate. None if the thread has ended. What `act` writes into the general registers of a
    /// thread inside a system call does not count; `set_state` is for that.
    pub fn with_state<R>(&self, mut act: impl FnMut(&mut Frame, &mut VectorState) -> R) -> Option<R> {
        self.visit(|frame, state| (act(frame, state), 0))
    }

    /// Like `with_state` for `act` that writes registers: it names them (`forced::RIP` and so on).
    pub fn set_state(&self, act: impl FnMut(&mut Frame, &mut VectorState) -> u32) -> Option<()> {
        let mut act = act;
        self.visit(|frame, state| ((), act(frame, state)))
    }

    fn visit<R>(&self, mut act: impl FnMut(&mut Frame, &mut VectorState) -> (R, u32)) -> Option<R> {
        if self.is_current() {
            return with_local(|rq, cpu| {
                // SAFETY: the running thread of this CPU, whose queue is locked
                let t = unsafe { &mut *rq.current };
                let frame = top_frame(t.stack);
                let user = t.user.as_deref_mut()?;
                user.fpu.save();
                super::perf::switch_out(cpu, &user.control, false);
                // SAFETY: the frame of the system call that is running
                let result = self.waiting_frame(unsafe { &*frame }, |seen| act(seen, &mut user.fpu));
                user.fpu.restore();
                super::perf::switch_in(cpu, &user.control);
                super::debug::load(cpu, Some(&user.control.debug));
                Some(result)
            })
            .flatten();
        }
        self.held.fetch_add(1, Ordering::AcqRel);
        let done = self.stopped(&mut act);
        if self.held.fetch_sub(1, Ordering::AcqRel) == 1 {
            wake(key(self));
        }
        done
    }
}

/// Where the stubs put the registers of user mode: the top of the thread's kernel stack.
fn top_frame(stack: usize) -> *mut Frame {
    (stack - size_of::<Frame>()) as *mut Frame
}

/// The registers the thread goes back to user mode with, while it is off its CPU, and whether it is inside the
/// kernel, so that they are not yet what it will have.
fn user_frame(t: &Thread) -> (*mut Frame, bool) {
    let saved = t.frame as *mut Frame;
    // SAFETY: the saved frame of a thread that is off its CPU
    if unsafe { (*saved).cs } & 3 == 3 { (saved, false) } else { (top_frame(t.stack), true) }
}

/// Called by the switch for a thread that is about to go back to user mode with `frame`: if it is suspended, it waits
/// among the sleepers of this CPU instead (true).
pub(super) fn parks(rq: &mut Rq, thread: *mut Thread, frame: *mut Frame) -> bool {
    // SAFETY: a thread of this CPU, whose queue is locked
    let t = unsafe { &mut *thread };
    let Some(user) = t.user.as_deref() else { return false };
    let control = &user.control;
    // SAFETY: the user frame the thread would resume
    if !control.stops() || unsafe { (*frame).cs } & 3 != 3 {
        return false;
    }
    if control.doom.lock().as_ref().is_some_and(|doomed| doomed()) {
        // it faults at once, and a fault in a program that ends just ends the thread
        // SAFETY: as above
        unsafe { (*frame).rip = 0 };
        return false;
    }
    let key = key(control);
    (t.state, t.key, t.until_tsc) = (State::Sleeping(cpu::ticks() + LOOK_AGAIN_TICKS), key, 0);
    rq.add_sleeper(thread);
    fence(Ordering::SeqCst);
    if control.stops() {
        return true;
    }
    rq.remove_sleeper(thread);
    (t.state, t.key) = (State::Ready, 0);
    false
}

/// Is the running thread suspended? Asked before the way back to user mode.
pub fn must_park() -> bool {
    let suspended = |rq: &mut Rq, _| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        let user = unsafe { (*rq.current).user.as_deref() };
        user.is_some_and(|u| u.control.stops())
    };
    with_local(suspended) == Some(true)
}
