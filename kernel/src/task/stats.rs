//! What the scheduler knows, as data: busy and idle ticks per CPU, and one record per thread. `top` and `threads`
//! use it. The counters are plain atomics written by their own CPU only, so counting costs a load and a store.

use super::rq::{HINTS, RQ, count};
use super::spawn::ALL;
use super::thread::{State, Thread};
use super::{MAX_CPUS, Vec};
use core::sync::atomic::{AtomicU64, Ordering};

static BUSY: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static IDLE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// One timer tick of `cpu`: it ran the idle thread or something else.
pub(super) fn tick(cpu: usize, idle: bool) {
    let counter = if idle { &IDLE[cpu] } else { &BUSY[cpu] };
    counter.store(counter.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
}

/// The same of one CPU, without allocating (for the timer interrupt).
pub fn ticks_of(cpu: usize) -> (u64, u64) {
    (BUSY[cpu].load(Ordering::Relaxed), IDLE[cpu].load(Ordering::Relaxed))
}

/// (busy ticks, idle ticks) since boot of every running CPU; a tick is 10 ms.
pub fn cpu_ticks() -> Vec<(u64, u64)> {
    (0..count()).map(|i| (BUSY[i].load(Ordering::Relaxed), IDLE[i].load(Ordering::Relaxed))).collect()
}

/// Threads every CPU has taken from another's queue since boot.
pub fn steals() -> Vec<u64> {
    (0..count()).map(|i| HINTS[i].steals.load(Ordering::Relaxed)).collect()
}

/// What a thread belongs to.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Kernel,
    User,
    Idle,
}

pub struct ThreadInfo {
    pub id: usize,
    pub state: &'static str,
    pub kind: Kind,
    /// Scheduler level, 0 is the top.
    pub level: u8,
    /// CPU time in ticks.
    pub ticks: u64,
    /// The CPU it is pinned to.
    pub pin: Option<usize>,
    /// The CPU it ran on last, or waits on.
    pub cpu: usize,
    /// The process of a user mode thread.
    pub process: Option<usize>,
}

fn info(t: &Thread) -> ThreadInfo {
    ThreadInfo {
        id: t.id,
        state: match t.state {
            State::Ready if t.on_cpu.load(Ordering::Relaxed) != 0 => "running",
            State::Ready => "ready",
            State::Sleeping(_) if t.key != 0 => "waiting",
            State::Sleeping(_) => "sleeping",
            State::Done => "done",
        },
        kind: if t.idle {
            Kind::Idle
        } else if t.user.is_some() {
            Kind::User
        } else {
            Kind::Kernel
        },
        level: t.priority.level(),
        ticks: t.ticks,
        pin: t.pin,
        cpu: t.home,
        process: t.user.as_ref().map(|u| u.process),
    }
}

/// Every thread that has not ended. All queues are locked for it (in the order of their CPUs, and nobody holds one
/// while waiting for another), so the list is a consistent snapshot.
pub fn threads() -> Vec<ThreadInfo> {
    let pointers: Vec<usize> = ALL.lock().iter().map(|p| p.0 as usize).collect();
    let mut list = Vec::with_capacity(pointers.len());
    let mut guards = Vec::with_capacity(MAX_CPUS);
    let was_on = crate::cpu::interrupts_enabled();
    crate::cpu::cli();
    guards.extend((0..count().max(1)).map(|c| RQ[c].0.lock()));
    list.extend(
        pointers.iter().map(|&p| unsafe { &*(p as *const Thread) }).filter(|t| t.state != State::Done).map(info),
    );
    guards.clear(); // the locks do not turn interrupts on: they were off already
    if was_on {
        crate::cpu::sti();
    }
    list
}

/// One line per thread: number, state, priority level, CPU time in ticks, pinned CPU.
pub fn thread_list() -> Vec<alloc::string::String> {
    threads()
        .iter()
        .map(|t| {
            let kind = match t.kind {
                Kind::Idle => " idle",
                Kind::User => " user",
                Kind::Kernel => "",
            };
            let pin = t.pin.map_or(alloc::string::String::new(), |p| alloc::format!(" cpu{p}"));
            alloc::format!(
                "thread {}: {}{kind}{pin}, level {}, {} ms CPU, last on CPU {}",
                t.id,
                t.state,
                t.level,
                t.ticks * 10,
                t.cpu
            )
        })
        .collect()
}
