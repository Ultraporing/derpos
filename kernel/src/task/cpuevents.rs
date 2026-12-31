//! Events of a whole CPU (`perf_event_open` with pid -1): software clocks and counters of everything that runs
//! there, from per CPU counters, and clock samples of whatever program the timer interrupts in user mode. Whether a
//! program may open one is the `perf_event_paranoid` setting's business (`process/perf.rs`).

use super::perf::{Event, Kind, Spec};
use super::sample::{self, At, nanoseconds};
use super::{MAX_CPUS, sw};
use crate::cpu;
use crate::sync::Lock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Events of all programs together.
const MOST: usize = 64;

/// What each CPU counted since it started: context switches, migrations to it and page faults.
pub static SWITCHES: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
pub static MIGRATIONS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
pub static FAULTS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

static LIST: Lock<Vec<Arc<Event>>> = Lock::new(Vec::new());
/// How many there are, so that the timer looks only then.
static OPEN: AtomicU32 = AtomicU32::new(0);

fn counter(event: &Event) -> u64 {
    let cpu = event.spec.cpu.unwrap_or(0).min(MAX_CPUS - 1);
    match event.spec.kind {
        Kind::Software(sw::CPU_CLOCK | sw::TASK_CLOCK) => nanoseconds(cpu::rdtsc()),
        Kind::Software(sw::CONTEXT_SWITCHES) => SWITCHES[cpu].load(Ordering::Relaxed),
        Kind::Software(sw::MIGRATIONS) => MIGRATIONS[cpu].load(Ordering::Relaxed),
        Kind::Software(sw::PAGE_FAULTS | sw::MINOR_FAULTS) => FAULTS[cpu].load(Ordering::Relaxed),
        _ => 0,
    }
}

/// Brings the event's counts up to now. The list's lock is held.
fn settle(event: &Event) {
    if !event.enabled() {
        return;
    }
    let now = nanoseconds(cpu::rdtsc());
    let time = now.saturating_sub(event.since.swap(now, Ordering::Relaxed));
    let value = counter(event);
    let base = event.base.swap(value, Ordering::Relaxed);
    event.count.fetch_add(value.saturating_sub(base), Ordering::Relaxed);
    event.time_enabled.fetch_add(time, Ordering::Relaxed);
    event.time_running.fetch_add(time, Ordering::Relaxed);
}

/// Starts counting from now.
fn start(event: &Event) {
    event.since.store(nanoseconds(cpu::rdtsc()), Ordering::Relaxed);
    event.base.store(counter(event), Ordering::Relaxed);
}

/// A new event of the CPU `spec.cpu`; Err with `-ENOSPC` if there are too many.
pub fn open(spec: Spec) -> Result<Arc<Event>, i64> {
    let event = Event::new(spec);
    start(&event);
    let mut room = Vec::with_capacity(MOST);
    let mut list = LIST.lock();
    if list.len() >= MOST {
        return Err(-28);
    }
    room.append(&mut list);
    room.push(event.clone());
    core::mem::swap(&mut *list, &mut room);
    OPEN.store(list.len() as u32, Ordering::Release);
    drop(list);
    Ok(event)
}

pub fn close(event: &Event) {
    let gone = {
        let mut list = LIST.lock();
        let at = list.iter().position(|e| e.id == event.id);
        let gone = at.map(|at| list.remove(at));
        OPEN.store(list.len() as u32, Ordering::Release);
        gone
    };
    drop(gone); // freed outside the lock
}

pub fn read(event: &Event) {
    let _list = LIST.lock();
    settle(event);
}

/// Enables, disables or (None) zeroes an event, or with `group` its whole group.
pub fn set_enabled(event: &Event, group: bool, set: Option<bool>) {
    let list = LIST.lock();
    let others = list.iter().filter(|e| group && e.spec.leader == event.spec.leader && e.id != event.id);
    for e in others.map(|e| &**e).chain([event]) {
        settle(e);
        match set {
            Some(on) => {
                if on && !e.enabled() {
                    start(e);
                }
                e.enable(on);
            }
            None => e.count.store(0, Ordering::Relaxed),
        }
    }
}

/// The events of a group, in the order they were made.
pub fn group(leader: u64) -> Vec<Arc<Event>> {
    let mut found = Vec::with_capacity(MOST);
    LIST.lock().iter().filter(|e| e.spec.leader == leader).for_each(|e| found.push(e.clone()));
    found
}

/// The timer interrupted `at` on this CPU (`user`: in user mode): clock events that are due take a sample. Returns
/// how many nanoseconds until the next one is due.
pub(super) fn timer(at: &At, user: bool) -> Option<u64> {
    if OPEN.load(Ordering::Acquire) == 0 {
        return None;
    }
    let mut next = None;
    let now = nanoseconds(cpu::rdtsc());
    for event in LIST.lock().iter() {
        let period = event.period.load(Ordering::Relaxed);
        if event.spec.cpu != Some(at.cpu) || period == 0 || !event.enabled() {
            continue;
        }
        let mut due = event.due.load(Ordering::Relaxed);
        if now >= due {
            if user && due != 0 {
                settle(event);
                sample::take(event, at, period);
            }
            due = now.saturating_add(period);
            event.due.store(due, Ordering::Relaxed);
        }
        next = Some(next.map_or(due - now, |n: u64| n.min(due - now)));
    }
    next
}
