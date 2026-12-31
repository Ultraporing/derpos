//! The performance events of a thread (`perf_event_open`): counted while the thread has its CPU. Hardware events use
//! the general counters of the CPU, taken in turns where there are more events than counters; breakpoints use the
//! debug registers. A thread's events are only changed while it is stopped or by itself (`Control::with_state`).

use super::control::Control;
use super::debug::Watches;
use crate::cpu::{self, pmu};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::cpuevents;
use super::ring::{Ring, Wake};
use super::sample::{self, At, nanoseconds};
use super::sw::{CONTEXT_SWITCHES, CPU_CLOCK, MIGRATIONS, MINOR_FAULTS, PAGE_FAULTS, TASK_CLOCK};
use crate::sync::Lock;
/// Events of one thread, and breakpoints of it (there are four debug registers).
const MOST: usize = 64;
const BREAKPOINTS: usize = 4;
const NO_COUNTER: u8 = u8::MAX;
const NO_SLOT: u8 = u8::MAX;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// The select of the event, without the enable and mode bits.
    Hardware(u64),
    Software(u64),
    /// DR7's two type bits and two length bits.
    Breakpoint {
        address: u64,
        condition: u8,
    },
}

/// What an event is made of.
#[derive(Clone, Copy)]
pub struct Spec {
    pub kind: Kind,
    /// Counts user mode (`exclude_user` off).
    pub user: bool,
    pub cpu: Option<usize>,
    /// The id of the group's leader, 0 for the event's own.
    pub leader: u64,
    pub disabled: bool,
    pub inherit: bool,
    pub enable_on_exec: bool,
    /// `execve` takes the event away from the thread.
    pub remove_on_exec: bool,
    pub period: u64,
    pub sigtrap: bool,
    pub sig_data: u64,
    /// PERF_SAMPLE_* bits, the format of the counts and when a reader wakes, for events that sample.
    pub sample_type: u64,
    pub read_format: u64,
    pub sample_id_all: bool,
    pub wake: Wake,
}

pub struct Event {
    pub spec: Spec,
    pub id: u64,
    enabled: AtomicBool,
    dead: AtomicBool,
    pub count: AtomicU64,
    pub time_enabled: AtomicU64,
    pub time_running: AtomicU64,
    /// The frame of the metadata page that the program mapped (`perf_event_mmap_page`), 0: none.
    pub page: AtomicU64,
    /// The buffer that samples go into (`mmap`, or another event's by `PERF_EVENT_IOC_SET_OUTPUT`).
    pub ring: Lock<Option<Arc<Ring>>>,
    /// Nanoseconds (clocks) or occurrences between samples, 0: counting only; when the next one is due.
    pub period: AtomicU64,
    pub due: AtomicU64,
    /// For an event of a whole CPU: when it was last brought up to date, and the CPU's counter then.
    pub since: AtomicU64,
    pub base: AtomicU64,
    /// The signal of an overflow (O_ASYNC), 0: none.
    pub signal: AtomicU32,
    pub asynchronous: AtomicBool,
}

impl Event {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) && !self.dead.load(Ordering::Relaxed)
    }

    pub(super) fn enable(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    /// A new event; its id is the leader of its group where `spec.leader` names none.
    pub(super) fn new(spec: Spec) -> Arc<Event> {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        let spec = Spec { leader: if spec.leader == 0 { id } else { spec.leader }, ..spec };
        Arc::new(Event {
            spec,
            id,
            enabled: AtomicBool::new(!spec.disabled),
            dead: AtomicBool::new(false),
            count: AtomicU64::new(0),
            time_enabled: AtomicU64::new(0),
            time_running: AtomicU64::new(0),
            page: AtomicU64::new(0),
            ring: Lock::new(None),
            period: AtomicU64::new(spec.period),
            due: AtomicU64::new(0),
            since: AtomicU64::new(0),
            base: AtomicU64::new(0),
            signal: AtomicU32::new(0),
            asynchronous: AtomicBool::new(false),
        })
    }

    /// `occurrences` of a counted thing happened: is a sample due (every `period`)?
    fn overflows(&self, occurrences: u64) -> bool {
        let period = self.period.load(Ordering::Relaxed);
        period != 0 && occurrences != 0 && self.count.load(Ordering::Relaxed) % period < occurrences
    }
}

struct Attached {
    event: Arc<Event>,
    counter: u8,
    active: bool,
    /// The debug register of a breakpoint: it keeps it as long as the thread has the event.
    slot: u8,
}

#[derive(Default)]
pub(super) struct Events {
    list: Vec<Attached>,
    since: u64,
    cpu: Option<usize>,
    /// Which hardware event gets the first counter next time.
    turn: usize,
}

/// Writes the metadata page: `index` names the counter for RDPMC (plus 1), `offset` what was counted before it.
fn publish(cpu: usize, event: &Event, index: u32) {
    let frame = event.page.load(Ordering::Acquire);
    // the page is the control page of the event's buffer, held by it while this lock is
    let ring = event.ring.lock();
    if frame == 0 || ring.as_ref().is_none_or(|r| r.frames()[0] != frame) {
        return;
    }
    let page = crate::phys::ptr::<u8>(frame);
    let hardware = matches!(event.spec.kind, Kind::Hardware(_)) && pmu::counters(cpu) != 0;
    // SAFETY: the event's own frame; the program reads it with the sequence lock at 8
    unsafe {
        let lock = page.add(8).cast::<u32>();
        let sequence = lock.read_volatile().wrapping_add(1);
        lock.write_volatile(sequence);
        page.add(12).cast::<u32>().write_volatile(index);
        page.add(16).cast::<u64>().write_volatile(event.count.load(Ordering::Relaxed));
        page.add(24).cast::<u64>().write_volatile(event.time_enabled.load(Ordering::Relaxed));
        page.add(32).cast::<u64>().write_volatile(event.time_running.load(Ordering::Relaxed));
        // cap_bit0_is_deprecated, cap_user_rdpmc
        page.add(40).cast::<u64>().write_volatile(2 | if hardware { 4 } else { 0 });
        page.add(48).cast::<u16>().write_volatile(pmu::width(cpu) as u16);
        lock.write_volatile(sequence.wrapping_add(1));
    }
}

/// The timer ticked while the thread runs: where hardware events wait for a counter, the next ones get their turn.
pub(super) fn tick(cpu: usize, control: &Control) {
    let wants = |a: &&Attached| matches!(a.event.spec.kind, Kind::Hardware(_)) && a.event.enabled();
    let counters = pmu::counters(cpu);
    let waiting = counters != 0 && control.events.lock().list.iter().filter(wants).count() > counters;
    if waiting {
        switch_out(cpu, control, false);
        switch_in(cpu, control);
    }
}

/// The thread gets the CPU. Interrupts are off. Its debug registers are rebuilt, so that an event closed from another
/// thread goes now: the caller loads them after this.
pub(super) fn switch_in(cpu: usize, control: &Control) {
    let mut events = control.events.lock();
    let moved = events.cpu.replace(cpu).is_some_and(|before| before != cpu);
    if moved {
        cpuevents::MIGRATIONS[cpu].fetch_add(1, Ordering::Relaxed);
    }
    if events.list.is_empty() {
        return;
    }
    let events = &mut *events;
    if events.list.iter().any(|a| matches!(a.event.spec.kind, Kind::Breakpoint { .. })) {
        arm(control, &events.list);
    }
    events.since = cpu::rdtsc();
    let many = events.list.len();
    let first = events.turn % many;
    events.turn = events.turn.wrapping_add(1);
    let (mut next, mut rdpmc) = (0, false);
    for n in 0..many {
        let a = &mut events.list[(first + n) % many];
        a.active = a.event.enabled() && a.event.spec.cpu.is_none_or(|only| only == cpu);
        if !a.active {
            continue;
        }
        match a.event.spec.kind {
            Kind::Hardware(select) if next < pmu::counters(cpu) => {
                pmu::start(cpu, next, select | if a.event.spec.user { pmu::USR } else { 0 });
                a.counter = next as u8;
                next += 1;
                if a.event.page.load(Ordering::Relaxed) != 0 {
                    rdpmc = true;
                    publish(cpu, &a.event, u32::from(a.counter) + 1);
                }
            }
            Kind::Software(MIGRATIONS) if moved => {
                a.event.count.fetch_add(1, Ordering::Relaxed);
            }
            Kind::Software(CPU_CLOCK | TASK_CLOCK) => {
                let period = a.event.period.load(Ordering::Relaxed);
                if period != 0 {
                    let count = a.event.count.load(Ordering::Relaxed);
                    let mut due = a.event.due.load(Ordering::Relaxed);
                    if due == 0 {
                        due = count.saturating_add(period);
                        a.event.due.store(due, Ordering::Relaxed);
                    }
                    arm_timer(cpu, due.saturating_sub(count));
                }
            }
            _ => {}
        }
    }
    pmu::set_rdpmc(cpu, rdpmc);
}

/// The thread leaves the CPU: what was counted goes to its events. Interrupts are off. `switched`: a context switch
/// that the program sees, not one of the kernel's own (saving the registers, a stop for a moment, a counter's turn).
pub(super) fn switch_out(cpu: usize, control: &Control, switched: bool) {
    if switched {
        cpuevents::SWITCHES[cpu].fetch_add(1, Ordering::Relaxed);
    }
    let mut events = control.events.lock();
    if events.list.is_empty() {
        return;
    }
    let time = nanoseconds(cpu::rdtsc().saturating_sub(events.since));
    for a in &mut events.list {
        let counter = core::mem::replace(&mut a.counter, NO_COUNTER);
        let counted = (counter != NO_COUNTER).then(|| pmu::stop(cpu, counter as usize));
        if !core::mem::take(&mut a.active) {
            continue;
        }
        let event = &a.event;
        event.time_enabled.fetch_add(time, Ordering::Relaxed);
        let (running, add) = match event.spec.kind {
            Kind::Hardware(_) => (counted.is_some(), counted.unwrap_or(0)),
            Kind::Software(CPU_CLOCK | TASK_CLOCK) => (true, time),
            Kind::Software(CONTEXT_SWITCHES) => (true, u64::from(switched)),
            _ => (true, 0),
        };
        if running {
            event.time_running.fetch_add(time, Ordering::Relaxed);
        }
        event.count.fetch_add(add, Ordering::Relaxed);
        publish(cpu, event, 0);
    }
    pmu::set_rdpmc(cpu, false);
}

/// The timer fires no later than in `ns` nanoseconds (at least 20 microseconds: a sample rate of 50 kHz).
fn arm_timer(cpu: usize, ns: u64) {
    super::switch::extra_timer(cpu);
    cpu::timer_arm_before(cpu::tsc_after_us(ns.clamp(20_000, 10_000_000) / 1000));
}

/// The timer interrupted the running thread (`frame`; only user mode is sampled): clock events that are due take a
/// sample, and the timer is set for the next one. Interrupts are off.
pub(super) fn timer(cpu: usize, control: Option<&Control>, at: &At, user: bool) {
    let mut next = cpuevents::timer(at, user);
    if let Some(events) = control.map(|c| c.events.lock()).filter(|e| !e.list.is_empty()) {
        let time = nanoseconds(cpu::rdtsc().saturating_sub(events.since));
        for a in &events.list {
            let period = a.event.period.load(Ordering::Relaxed);
            let clock = matches!(a.event.spec.kind, Kind::Software(CPU_CLOCK | TASK_CLOCK));
            if !clock || period == 0 || !a.active || a.event.spec.cpu.is_some_and(|only| only != cpu) {
                continue;
            }
            let count = a.event.count.load(Ordering::Relaxed).saturating_add(time);
            let mut due = a.event.due.load(Ordering::Relaxed);
            if count >= due {
                if user {
                    sample::take(&a.event, at, period);
                }
                due = count.saturating_add(period);
                a.event.due.store(due, Ordering::Relaxed);
            }
            next = Some(next.map_or(due - count, |n| n.min(due - count)));
        }
    }
    if let Some(ns) = next {
        arm_timer(cpu, ns);
    }
}

/// The debug registers the breakpoints of the list ask for.
fn watches(list: &[Attached]) -> Watches {
    let mut watches = Watches::default();
    for a in list {
        let Kind::Breakpoint { address, condition } = a.event.spec.kind else { continue };
        let slot = usize::from(a.slot);
        if slot < BREAKPOINTS && !a.event.dead.load(Ordering::Relaxed) {
            watches.address[slot] = address;
            watches.control |= u64::from(a.event.enabled()) << (2 * slot) | u64::from(condition) << (16 + 4 * slot);
        }
    }
    watches
}

/// The debug registers follow the list (only Linux programs have events; Windows programs set the registers
/// themselves).
fn arm(control: &Control, list: &[Attached]) {
    control.debug.set(watches(list));
}

/// A new event of the thread; Err with `-ENOSPC` if it has no room for it, `-ESRCH` if it has ended.
pub fn add_event(control: &Control, spec: Spec) -> Result<Arc<Event>, i64> {
    let event = Event::new(spec);
    // the room is made before the lock is taken: nothing is allocated under it
    let (mut list, mut gone) = (Vec::with_capacity(MOST), Vec::with_capacity(MOST));
    let full = control
        .with_state(|_, _| {
            let mut events = control.events.lock();
            events.list.iter().filter(|a| !a.event.dead.load(Ordering::Relaxed)).count() >= MOST
                || matches!(spec.kind, Kind::Breakpoint { .. }) && live_breakpoints(&events.list) >= BREAKPOINTS
                || {
                    // dead ones go, the new one comes; what goes is freed after the lock
                    for a in events.list.drain(..) {
                        match a.event.dead.load(Ordering::Relaxed) {
                            true => gone.push(a),
                            false => list.push(a),
                        }
                    }
                    let taken = |slot: u8| list.iter().any(|a| a.slot == slot);
                    let slot = match spec.kind {
                        Kind::Breakpoint { .. } => (0..BREAKPOINTS as u8).find(|&s| !taken(s)).unwrap_or(NO_SLOT),
                        _ => NO_SLOT,
                    };
                    list.push(Attached { event: event.clone(), counter: NO_COUNTER, active: false, slot });
                    core::mem::swap(&mut events.list, &mut list);
                    arm(control, &events.list);
                    false
                }
        })
        .ok_or(-3i64)?;
    if full { Err(-28) } else { Ok(event) }
}

fn live_breakpoints(list: &[Attached]) -> usize {
    let live = |a: &&Attached| !a.event.dead.load(Ordering::Relaxed);
    list.iter().filter(live).filter(|a| matches!(a.event.spec.kind, Kind::Breakpoint { .. })).count()
}

/// The last descriptor of the event is closed. Its own thread lets go of it at once, another one at its next switch
/// or breakpoint (this may run with interrupts off, where nobody can be stopped).
pub fn detach(control: Option<&Control>, event: &Event) {
    event.dead.store(true, Ordering::Release);
    if let Some(control) = control.filter(|c| c.is_current()) {
        control.with_state(|_, _| arm(control, &control.events.lock().list));
    }
}

/// Switches an event, or with `group` all events of its group, on or off (`set` None: only zeroes their counts).
pub fn set_enabled(control: &Control, event: &Event, group: bool, set: Option<bool>) {
    event.due.store(0, Ordering::Relaxed); // a new period from here
    let act = |event: &Event| match set {
        Some(on) => event.enabled.store(on, Ordering::Relaxed),
        None => event.count.store(0, Ordering::Relaxed),
    };
    let done = control.with_state(|_, _| {
        let events = control.events.lock();
        let others = events.list.iter().filter(|a| group && a.event.spec.leader == event.spec.leader);
        others.for_each(|a| act(&a.event));
        act(event);
        arm(control, &events.list);
    });
    if done.is_none() {
        act(event); // the thread has ended
    }
}

/// The events of a group, by the leader's id, in the order they were made.
impl Control {
    pub fn group(&self, leader: u64) -> Vec<Arc<Event>> {
        let mut found = Vec::with_capacity(MOST);
        let events = self.events.lock();
        let members = events.list.iter().filter(|a| a.event.spec.leader == leader);
        members.filter(|a| !a.event.dead.load(Ordering::Relaxed)).for_each(|a| found.push(a.event.clone()));
        found
    }
}

/// A new thread counts for the events of the running one that are inherited.
pub(super) fn inherit(child: &Control) {
    let Some(parent) = super::control::control(None) else { return };
    let mut list = Vec::with_capacity(MOST);
    for a in parent.events.lock().list.iter().filter(|a| a.event.spec.inherit) {
        list.push(Attached { event: a.event.clone(), counter: NO_COUNTER, active: false, slot: a.slot });
    }
    let mut events = child.events.lock();
    events.list = list;
    arm(child, &events.list);
}

/// `execve`: events that wait for it start, those that end with the old program go.
pub fn on_exec() {
    let Some(control) = super::control::control(None) else { return };
    // nothing is allocated or freed under the lock
    let (mut kept, mut gone) = (Vec::with_capacity(MOST), Vec::with_capacity(MOST));
    control.with_state(|_, _| {
        let mut events = control.events.lock();
        for a in events.list.drain(..) {
            if a.event.spec.remove_on_exec {
                gone.push(a);
                continue;
            }
            if a.event.spec.enable_on_exec {
                a.event.enabled.store(true, Ordering::Relaxed);
            }
            kept.push(a);
        }
        core::mem::swap(&mut events.list, &mut kept);
        arm(&control, &events.list);
    });
}

/// A page fault of the running thread at `address`; one from user mode may be sampled.
pub fn count_fault(frame: &cpu::Frame, pid: u32, address: u64) {
    let cpu = super::current_cpu();
    cpuevents::FAULTS[cpu].fetch_add(1, Ordering::Relaxed);
    let Some(control) = super::control::control(None) else { return };
    let tid = super::current_tid();
    for a in &control.events.lock().list {
        if a.event.enabled() && matches!(a.event.spec.kind, Kind::Software(PAGE_FAULTS | MINOR_FAULTS)) {
            a.event.count.fetch_add(1, Ordering::Relaxed);
            if a.event.overflows(1) {
                let period = a.event.period.load(Ordering::Relaxed);
                sample::take(&a.event, &At { frame, pid, tid, cpu, address }, period);
            }
        }
    }
}

/// The breakpoint events of the running thread that its last debug exception hit, counted. None if it was not a
/// breakpoint of an event: then the exception is the program's (single step, `int1`).
pub fn breakpoint_hits() -> Option<Vec<Arc<Event>>> {
    let mut hit = Vec::with_capacity(BREAKPOINTS);
    let control = super::control::control(None)?;
    let status = control.debug.get().status;
    let events = control.events.lock();
    let any = events.list.iter().any(|a| matches!(a.event.spec.kind, Kind::Breakpoint { .. }));
    // BS: a single step
    if !any || status & 0xF == 0 || status & 1 << 14 != 0 {
        return None;
    }
    for a in &events.list {
        if a.slot < BREAKPOINTS as u8 && status >> a.slot & 1 != 0 && a.event.enabled() {
            a.event.count.fetch_add(1, Ordering::Relaxed);
            hit.push(a.event.clone());
        }
    }
    arm(&control, &events.list); // what was closed from another thread goes now
    drop(events);
    super::debug::reload_watches();
    Some(hit)
}
