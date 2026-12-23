//! Sleeping, waiting for a key, and waking: a sleeper is linked into the sleepers of its CPU, so `wake` looks only at
//! the CPUs that have any and never at the whole thread table.

use super::rq::{HINTS, IDLE, RQ, count, with_local};
use super::thread::State;
use super::yield_now;
use crate::cpu;
use core::sync::atomic::{Ordering, fence};

/// Blocks the calling thread for at least `ticks` timer ticks.
pub fn sleep(ticks: u64) {
    wait(0, ticks)
}

/// Blocks the calling thread until `wake(key)` or, at the latest, for `ticks`
/// timer ticks (a tick is 10 ms). The caller checks its condition again after
/// returning; a wake-up that comes just before the call is not lost for long.
/// Where it must not be lost at all: `prepare_wait`, check, then `yield_now` or `cancel_wait`.
pub fn wait(key: usize, ticks: u64) {
    prepare_wait(key, ticks);
    yield_now();
}

/// Blocks the calling thread for at least `microseconds`, finer than a tick: the CPU's APIC timer is armed
/// for the wake-up time (the tick rate stays 100 Hz). Before the scheduler runs it waits busily.
pub fn sleep_us(microseconds: u64) {
    wait_us(0, microseconds)
}

/// Like `wait`, with a limit in microseconds instead of ticks.
pub fn wait_us(key: usize, microseconds: u64) {
    let until = cpu::tsc_after_us(microseconds).max(1);
    // only the TSC time wakes it
    if park(State::Sleeping(u64::MAX), key, until) {
        yield_now();
    } else {
        cpu::delay_us(microseconds);
    }
}

/// Like `prepare_wait` with a limit in microseconds: a `wake` from now on counts. False before the scheduler runs.
pub fn prepare_wait_us(key: usize, microseconds: u64) -> bool {
    park(State::Sleeping(u64::MAX), key, cpu::tsc_after_us(microseconds).max(1))
}

/// Marks the calling thread as waiting for `key` without giving up the CPU yet: a `wake` from now on counts.
pub fn prepare_wait(key: usize, ticks: u64) {
    park(State::Sleeping(cpu::ticks() + ticks), key, 0);
}

/// What was waited for is there already.
pub fn cancel_wait() {
    with_local(|rq, _| {
        let t = rq.current;
        rq.remove_sleeper(t);
        let t = unsafe { &mut *t };
        (t.state, t.key, t.until_tsc) = (State::Ready, 0, 0);
    });
}

/// The running thread goes to the sleepers of this CPU (it stays on the CPU until the next switch). False before the
/// scheduler runs.
fn park(state: State, key: usize, until_tsc: u64) -> bool {
    with_local(|rq, _| {
        let t = rq.current;
        let th = unsafe { &mut *t };
        (th.state, th.key, th.until_tsc) = (state, key, until_tsc);
        rq.add_sleeper(t);
        // a wake-up must find it before the caller looks at its condition
        fence(Ordering::SeqCst);
    })
    .is_some()
}

/// Makes the threads waiting for `key` runnable. They stay in the queue of the CPU they last ran on, for the warm
/// caches; an idle CPU is told to take them (or that CPU is, if it is idle itself), and a CPU that runs a thread
/// of a lower level is told to switch at once instead of at its next tick.
pub fn wake(key: usize) {
    fence(Ordering::SeqCst); // the caller's release of what the sleepers wait for comes before the look at them
    let mut targets = [0u32; 8];
    let mut found = 0;
    let mut taken = 0u64; // CPUs that already got a message
    let cpus = count();
    for c in 0..cpus {
        if HINTS[c].sleepers.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let (best, rank) = {
            let mut rq = RQ[c].0.lock();
            let mut woken = rq.take_sleepers(|t| {
                let hit = t.key == key && matches!(t.state, State::Sleeping(_));
                if hit {
                    (t.state, t.key, t.until_tsc) = (State::Ready, 0, 0);
                }
                hit
            });
            let mut best = u8::MAX;
            while let Some(t) = unsafe { woken.as_mut() } {
                let next = t.next;
                if woken != rq.current {
                    best = best.min(t.priority.level());
                    rq.push(woken);
                }
                woken = next;
            }
            let current = unsafe { &*rq.current };
            (best, if current.idle { u8::MAX } else { current.priority.level() })
        };
        if best == u8::MAX || found == targets.len() {
            continue;
        }
        // an idle CPU is claimed by clearing its bit: only one waker sends it the message
        let idle = IDLE.load(Ordering::Relaxed) & !taken;
        let here = 1u64 << c;
        let mut target = if idle & here != 0 {
            here
        } else if idle != 0 {
            idle & idle.wrapping_neg() // the lowest idle CPU
        } else {
            0
        };
        if target != 0 {
            if IDLE.fetch_and(!target, Ordering::AcqRel) & target == 0 {
                continue; // somebody else has it
            }
        } else if best < rank {
            target = here; // preempt what runs there
        }
        if target != 0 {
            taken |= target;
            targets[found] = HINTS[target.trailing_zeros() as usize].apic.load(Ordering::Relaxed);
            found += 1;
        }
    }
    targets[..found].iter().for_each(|&id| cpu::reschedule(id));
}
