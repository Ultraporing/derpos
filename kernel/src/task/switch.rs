//! The context switch: what runs next on this CPU, from its own queue, or stolen when that is empty.

use super::rq::{HINTS, IDLE, RQ, Rq, count, this_cpu, with_local};
use super::thread::{Link, State, Thread};
use super::{control, kernel_root, load_root, mlfq, perf, spawn, stats};
use crate::cpu::{self, Frame, features};
use crate::paging;
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Called by the interrupt handler: returns the frame to resume.
pub fn switch(frame: *mut Frame) -> *mut Frame {
    let cpus = count();
    if cpus == 0 {
        return frame;
    }
    crate::cpu::tlb::restore_write_protect();
    let cpu = this_cpu(cpus);
    let mut rq = RQ[cpu].0.lock();
    let now = cpu::ticks();
    let current = rq.current;
    wake_due(&mut rq, now);
    if now >= rq.lifted + mlfq::BOOST_TICKS {
        rq.lifted = now;
        rq.lift_all();
    }
    let t = unsafe { &mut *current };
    if t.state == State::Ready && !t.idle && t.link == Link::None && !control::parks(&mut rq, current, frame) {
        rq.push(current); // behind the others of its level
    }
    // a suspended thread that would go back to user mode is parked, and the next one is looked for
    let next = loop {
        let found = NonNull::new(rq.pop(current, false)).or_else(|| NonNull::new(steal(cpu, cpus)));
        let Some(found) = found else { break rq.idle };
        let next = found.as_ptr();
        // SAFETY: a thread that was just taken from a queue; its saved frame is current
        let saved = if next == current { frame } else { unsafe { found.as_ref() }.frame as *mut Frame };
        if !control::parks(&mut rq, next, saved) {
            break next;
        }
    };
    let n = unsafe { &mut *next };
    let bit = 1u64 << cpu;
    if n.idle != (IDLE.load(Ordering::Relaxed) & bit != 0) {
        if n.idle {
            IDLE.fetch_or(bit, Ordering::AcqRel);
        } else {
            IDLE.fetch_and(!bit, Ordering::AcqRel);
        }
    }
    if next == current {
        return frame;
    }
    n.home = cpu;
    t.frame = frame as usize;
    n.on_cpu.store(1, Ordering::Relaxed);
    rq.current = next;
    HINTS[cpu].console.store(n.console, Ordering::Relaxed);
    let hint = &HINTS[cpu];
    hint.switches.store(hint.switches.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    if let Some(user) = &mut t.user {
        user.fpu.save();
        perf::switch_out(cpu, &user.control, !user.control.held_by_kernel());
        if user.compat_root == 0 {
            user.data = cpu::data_selectors();
            // the program may have written its bases itself (WRFSBASE, WRGSBASE)
            if features::fsgsbase() {
                (user.fs_base, user.gs_base) = (features::read_fs_base(), features::read_gs_base());
            }
        }
        if user.compat_root != 0 {
            user.selectors = cpu::segments();
            if let Some((_, data)) = &mut user.ldt {
                *data = cpu::ldt::data_segments();
            }
        }
    }
    match &n.user {
        Some(user) => {
            features::set_xfd(cpu, user.fpu.xfd());
            user.fpu.restore();
            perf::switch_in(cpu, &user.control);
            super::debug::load(cpu, Some(&user.control.debug));
            let compat = (user.compat_root != 0).then_some((user.root, user.compat_root));
            cpu::set_user_mode(cpu, n.stack as u64, compat);
            if compat.is_some() {
                cpu::load_segments(cpu, user.tls, user.selectors); // the bases come from the descriptors
            } else {
                cpu::load_data_selectors(user.data); // before the bases: a null selector clears them
                cpu::set_fs_base(user.fs_base);
                cpu::set_gs_base(user.gs_base);
            }
            load_root(if n.identity { paging::identity_root() } else { user.root });
            cpu::ldt::set(cpu, user.ldt.as_ref().map(|(table, data)| (&**table, *data, user.selectors)));
        }
        None => {
            super::debug::load(cpu, None);
            load_root(if n.identity { paging::identity_root() } else { kernel_root() });
        }
    }
    let resume = n.frame as *mut Frame;
    // the stub releases the old thread once it is off its stack
    unsafe { (*resume).error = t.on_cpu.as_ptr() as u64 };
    if t.state == State::Done {
        spawn::release(current);
    }
    resume
}

/// Wakes the sleepers of this CPU that are due, and arms its timer for the earliest sub-tick one.
fn wake_due(rq: &mut Rq, now: u64) {
    let now_tsc = cpu::rdtsc();
    let mut earliest = u64::MAX;
    let mut due = rq.take_sleepers(|t| {
        let tick = matches!(t.state, State::Sleeping(until) if now >= until);
        if tick || t.until_tsc != 0 && now_tsc >= t.until_tsc {
            t.state = State::Ready;
            (t.key, t.until_tsc) = (0, 0);
            true
        } else {
            if t.until_tsc != 0 {
                earliest = earliest.min(t.until_tsc);
            }
            false
        }
    });
    while let Some(t) = unsafe { due.as_mut() } {
        let next = t.next;
        if due != rq.current {
            rq.push(due); // the running one goes back by itself
        }
        due = next;
    }
    if earliest != u64::MAX {
        cpu::timer_arm_before(earliest);
    }
}

/// An idle CPU takes a ready thread from the busiest other queue. Only tries the locks, so no CPU waits for another.
fn steal(cpu: usize, cpus: usize) -> *mut Thread {
    let mut tried = 1u64 << cpu;
    let mut spins = 0;
    while spins < 8 {
        let busiest = (0..cpus)
            .filter(|&c| tried >> c & 1 == 0)
            .map(|c| (HINTS[c].ready.load(Ordering::Relaxed), c))
            .filter(|&(ready, _)| ready > 0)
            .max();
        let Some((_, victim)) = busiest else { break };
        match RQ[victim].0.try_lock() {
            Some(mut queue) => {
                tried |= 1 << victim;
                let t = queue.pop(null_mut(), true);
                if let Some(th) = unsafe { t.as_mut() } {
                    th.home = cpu;
                    let hint = &HINTS[cpu];
                    hint.steals.store(hint.steals.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
                    return t;
                }
            }
            None => {
                spins += 1;
                core::hint::spin_loop();
            }
        }
    }
    null_mut()
}

/// Which CPUs have their timer set earlier for a sample, and when they last charged a tick.
static EXTRA: [AtomicBool; super::MAX_CPUS] = [const { AtomicBool::new(false) }; super::MAX_CPUS];
static CHARGED: [AtomicU64; super::MAX_CPUS] = [const { AtomicU64::new(0) }; super::MAX_CPUS];

pub(super) fn extra_timer(cpu: usize) {
    EXTRA[cpu].store(true, Ordering::Relaxed);
}

/// The timer ticked: the running thread has used a tick of its allotment.
pub fn charge() {
    with_local(|rq, cpu| {
        // a timer that a sampling event set earlier is not a tick of the thread's allotment
        let now = cpu::rdtsc();
        let tick = cpu::tsc_per_second() / cpu::TIMER_HZ;
        if EXTRA[cpu].swap(false, Ordering::Relaxed) && now < CHARGED[cpu].load(Ordering::Relaxed) + tick * 9 / 10 {
            return;
        }
        CHARGED[cpu].store(now, Ordering::Relaxed);
        let t = unsafe { &mut *rq.current };
        t.priority.charge();
        t.ticks += 1;
        stats::tick(cpu, t.idle);
        if let Some(user) = t.user.as_deref() {
            perf::tick(cpu, &user.control);
        }
    });
}
