//! What the scheduler knows, as data: busy and idle ticks per CPU, and one record per thread. `top` and `threads`
//! use it. The counters are plain atomics written by their own CPU only, so counting costs a load and a store.

use super::{MAX_CPUS, SCHEDULER, State, Vec};
use core::sync::atomic::{AtomicU64, Ordering};

static BUSY: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static IDLE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// One timer tick of `cpu`: it ran the idle thread or something else.
pub(super) fn tick(cpu: usize, idle: bool) {
    let counter = if idle { &IDLE[cpu] } else { &BUSY[cpu] };
    counter.store(counter.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
}

/// (busy ticks, idle ticks) since boot of every running CPU; a tick is 10 ms.
pub fn cpu_ticks() -> Vec<(u64, u64)> {
    let cpus = SCHEDULER.lock().cpus;
    (0..cpus).map(|i| (BUSY[i].load(Ordering::Relaxed), IDLE[i].load(Ordering::Relaxed))).collect()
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
    /// The process of a user mode thread.
    pub process: Option<usize>,
}

/// Every thread that has not ended.
pub fn threads() -> Vec<ThreadInfo> {
    let s = SCHEDULER.lock();
    s.threads
        .iter()
        .enumerate()
        .filter(|(_, t)| t.state != State::Done)
        .map(|(id, t)| ThreadInfo {
            id,
            state: match t.state {
                State::Ready if t.on_cpu.load(Ordering::Relaxed) != 0 => "running",
                State::Ready => "ready",
                State::Sleeping(u64::MAX) => "claimed",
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
            process: t.user.as_ref().map(|u| u.process),
        })
        .collect()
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
            alloc::format!("thread {}: {}{kind}{pin}, level {}, {} ms CPU", t.id, t.state, t.level, t.ticks * 10)
        })
        .collect()
}
