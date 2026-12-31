//! `perf_event_open`: hardware counters (where the processor has a performance monitoring unit), software counters and
//! hardware breakpoints of a thread of this run, or software counters of a whole CPU. Clock, page fault and breakpoint
//! events sample into the mapped ring buffer (`perf_map.rs`). Only user mode is sampled and reported: nothing of the
//! kernel gets out. The `perf_event_paranoid` setting is Linux's (2 by default): a CPU's events, which see other
//! programs, need 0 or less, which only the person at the keyboard can set (`settings set`).

use super::*;
use crate::cpu::pmu;
use crate::task::{Control, Event, EventKind, SAMPLE_CALLCHAIN, SAMPLE_KNOWN, SAMPLE_READ, Spec, Wake, sw};
use alloc::sync::Weak;

const EACCES: i64 = -13;
const ENOSPC: i64 = -28;
const E2BIG: i64 = -7;
const EOPNOTSUPP: i64 = -95;

const TYPE_HARDWARE: u32 = 0;
const TYPE_SOFTWARE: u32 = 1;
const TYPE_RAW: u32 = 4;
const TYPE_BREAKPOINT: u32 = 5;
/// The bytes of `perf_event_attr` that are known (up to `sig_data`); more has to be zero.
const ATTR: usize = 128;
const FORMAT_ENABLED: u64 = 1;
const FORMAT_RUNNING: u64 = 2;
const FORMAT_ID: u64 = 4;
const FORMAT_GROUP: u64 = 8;
const FORMAT_LOST: u64 = 16;
/// Samples a second at most (Linux's `perf_event_max_sample_rate` is higher).
const FASTEST: u64 = 50_000;

pub(super) struct PerfFd {
    pub event: Arc<Event>,
    /// The thread that is counted; none for an event of a CPU.
    pub(super) thread: Weak<Control>,
    wide: bool,
    format: u64,
}

impl PerfFd {
    /// Has the ring buffer something for a `poll`?
    pub(super) fn readable(&self) -> bool {
        self.event.ring.lock().as_ref().is_some_and(|ring| ring.ready())
    }
}

impl Drop for PerfFd {
    fn drop(&mut self) {
        if self.wide {
            crate::task::close_cpu_event(&self.event);
        } else {
            crate::task::detach(self.thread.upgrade().as_deref(), &self.event);
        }
    }
}

/// The attribute bits.
const DISABLED: u64 = 1;
const INHERIT: u64 = 1 << 1;
const EXCLUDE_USER: u64 = 1 << 4;
const EXCLUDE_KERNEL: u64 = 1 << 5;
const FREQUENCY: u64 = 1 << 10;
const ENABLE_ON_EXEC: u64 = 1 << 12;
const WATERMARK: u64 = 1 << 14;
const SAMPLE_ID_ALL: u64 = 1 << 18;
const REMOVE_ON_EXEC: u64 = 1 << 36;
const SIGTRAP: u64 = 1 << 37;

fn field(attr: &[u8; ATTR], at: usize) -> u64 {
    u64::from_le_bytes(attr[at..at + 8].try_into().unwrap())
}

/// DR7's condition of a breakpoint: `bp_type` 2 write, 3 read and write, 4 execute, and its length.
fn breakpoint(kind: u32, address: u64, length: u64) -> Result<EventKind, i64> {
    let bits = match length {
        1 => 0,
        2 => 1,
        4 => 3,
        8 => 2,
        _ => return Err(EINVAL),
    };
    let condition = match kind {
        2 => 1 | bits << 2,
        3 => 3 | bits << 2,
        // an execution breakpoint: Linux asks for the size of a long as its length
        4 if length == 8 || length == 4 => 0,
        _ => return Err(EINVAL),
    };
    let aligned = kind == 4 || address % length == 0;
    let own = address.checked_add(length).is_some_and(|end| end <= 1 << 47);
    if aligned && own { Ok(EventKind::Breakpoint { address, condition }) } else { Err(EINVAL) }
}

/// The period of samples: nanoseconds for a clock (from the frequency if that is asked for), else occurrences.
fn period(kind: EventKind, value: u64, frequency: bool) -> Result<u64, i64> {
    let clock = matches!(kind, EventKind::Software(sw::CPU_CLOCK | sw::TASK_CLOCK));
    match (frequency, clock) {
        _ if value == 0 => Ok(0),
        (true, _) if value > 100_000 => Err(EINVAL),
        (true, true) => Ok(1_000_000_000 / value.min(FASTEST)),
        // counted things have no rate to follow: every one of them is taken
        (true, false) => Ok(1),
        (false, true) => Ok(value.max(1_000_000_000 / FASTEST)),
        (false, false) => Ok(value),
    }
}

impl Process {
    /// The attribute at `address`, its unknown rest zero.
    fn perf_attr(&mut self, address: u64) -> Result<[u8; ATTR], i64> {
        let size = self.take::<8>(address).ok_or(EFAULT)?;
        let size = match u32::from_le_bytes([size[4], size[5], size[6], size[7]]) as u64 {
            0 => 64,
            size @ 64..=4096 => size,
            _ => return Err(E2BIG),
        };
        if !self.accessible(address, size, false) {
            return Err(EFAULT);
        }
        let mut attr = [0u8; ATTR];
        usercopy::read_slice(address, &mut attr[..(size as usize).min(ATTR)]);
        for at in ATTR as u64..size {
            if usercopy::read::<u8>(address + at) != 0 {
                return Err(E2BIG);
            }
        }
        Ok(attr)
    }

    /// The thread `pid` means: 0 the caller, else one of this run (its own, its forked children's, its parent's).
    fn perf_thread(&mut self, pid: i32) -> Result<Arc<Control>, i64> {
        let tid = match pid {
            0 => return crate::task::control(None).ok_or(ESRCH),
            p if p < 0 => return Err(ESRCH),
            p if p as u32 == self.id => self.own.first.load(Ordering::Acquire),
            p => {
                let table = self.shared.table.lock();
                // the id of a forked process stands for its first thread
                let found = table.iter().find(|(id, _)| *id == p as u32);
                if found.is_some_and(|(_, o)| o.undumpable.load(Ordering::Acquire)) {
                    return Err(EACCES);
                }
                let tid = found.map(|(_, o)| o.first.load(Ordering::Acquire)).unwrap_or(p as u32);
                if !table.iter().any(|(_, own)| own.targets.send(tid, 0)) {
                    return Err(ESRCH);
                }
                tid
            }
        };
        crate::task::control_of_tid(tid).ok_or(ESRCH)
    }

    pub(super) fn perf_of(&mut self, descriptor: u64) -> Option<Arc<PerfFd>> {
        match self.special_of(descriptor) {
            Some(fds::Special::Perf(perf)) => Some(perf),
            _ => None,
        }
    }

    pub(super) fn perf_event_open(&mut self, [attr, pid, cpu, group, flags]: [u64; 5]) -> i64 {
        match self.open_event(attr, pid as i32, cpu as i32, group as i32, flags) {
            Ok(descriptor) => descriptor,
            Err(error) => error,
        }
    }

    fn open_event(&mut self, attr: u64, pid: i32, cpu: i32, group: i32, flags: u64) -> Result<i64, i64> {
        if flags & !0xB != 0 {
            return Err(EINVAL);
        }
        let attr = self.perf_attr(attr)?;
        let (kind, config, bits) = (field(&attr, 0) as u32, field(&attr, 8), field(&attr, 40));
        let (value, sample_type, format) = (field(&attr, 16), field(&attr, 24), field(&attr, 32));
        let wide = pid == -1;
        let paranoid = crate::settings::perf_paranoid();
        let only = match cpu {
            -1 => None,
            c if c >= 0 && (c as usize) < crate::task::cpu_count() => Some(c as usize),
            _ => return Err(EINVAL),
        };
        if wide && only.is_none() {
            return Err(EINVAL);
        }
        // a whole CPU shows what other programs do; the kernel's side is only ever counted, never shown
        if wide && paranoid >= 1 || bits & EXCLUDE_KERNEL == 0 && paranoid >= 2 {
            return Err(EACCES);
        }
        // as Linux: a SIGTRAP must not reach the program that `execve` brings
        let remove = bits & REMOVE_ON_EXEC != 0;
        if remove && bits & ENABLE_ON_EXEC != 0 || !remove && bits & SIGTRAP != 0 {
            return Err(EINVAL);
        }
        if format & !0x1F != 0 || format & FORMAT_GROUP != 0 && bits & INHERIT != 0 {
            return Err(EINVAL);
        }
        if sample_type & !SAMPLE_KNOWN != 0 || sample_type & SAMPLE_READ != 0 && format & FORMAT_GROUP != 0 {
            return Err(EINVAL);
        }
        let counters = pmu::counters(crate::task::current_cpu());
        let kind = match kind {
            TYPE_HARDWARE if counters != 0 && !wide => EventKind::Hardware(pmu::generic(config).ok_or(-2i64)?),
            TYPE_RAW if counters != 0 && !wide => EventKind::Hardware(pmu::raw(config)),
            TYPE_SOFTWARE if config <= 9 => EventKind::Software(config),
            // bp_type follows wakeup_events
            TYPE_BREAKPOINT if !wide => {
                breakpoint((field(&attr, 48) >> 32) as u32, field(&attr, 56), field(&attr, 64))?
            }
            _ => return Err(-2), // ENOENT
        };
        // no overflow interrupt of the counters yet: they are only counted
        if value != 0 && matches!(kind, EventKind::Hardware(_)) {
            return Err(EOPNOTSUPP);
        }
        // a chain of another program's frames is its memory
        if wide && sample_type & SAMPLE_CALLCHAIN != 0 && paranoid >= 0 {
            return Err(EACCES);
        }
        let thread = if wide { None } else { Some(self.perf_thread(pid)?) };
        let leader = match group {
            -1 => 0,
            _ if flags & 1 != 0 => 0,
            fd => {
                let leader = self.perf_of(fd as u64).ok_or(EBADF)?;
                let same = match &thread {
                    Some(thread) => leader.thread.upgrade().is_some_and(|t| Arc::ptr_eq(&t, thread)),
                    None => leader.wide && leader.event.spec.cpu == only,
                };
                if !same {
                    return Err(EINVAL);
                }
                leader.event.spec.leader
            }
        };
        let wakeup = field(&attr, 48) as u32;
        let wake = match bits & WATERMARK != 0 {
            true => Wake { events: 0, bytes: wakeup },
            false => Wake { events: wakeup, bytes: 0 },
        };
        let spec = Spec {
            kind,
            user: bits & EXCLUDE_USER == 0,
            cpu: only,
            leader,
            disabled: bits & DISABLED != 0,
            inherit: bits & INHERIT != 0,
            enable_on_exec: bits & ENABLE_ON_EXEC != 0,
            remove_on_exec: remove,
            period: period(kind, value, bits & FREQUENCY != 0)?,
            sigtrap: bits & SIGTRAP != 0,
            sig_data: field(&attr, 120),
            sample_type,
            read_format: format,
            sample_id_all: bits & SAMPLE_ID_ALL != 0,
            wake,
        };
        let event = match &thread {
            None => crate::task::open_cpu_event(spec)?,
            Some(thread) => {
                self.own.unlock();
                let event = crate::task::add_event(thread, spec);
                self.own.lock();
                event?
            }
        };
        let thread = thread.as_ref().map_or_else(Weak::new, Arc::downgrade);
        let perf = PerfFd { event, thread, wide, format };
        let descriptor = self.add_special(fds::Special::Perf(Arc::new(perf)));
        self.close_on_exec(descriptor, flags & 8 != 0);
        Ok(descriptor)
    }

    /// Saves what has been counted so far; a thread is stopped for it for a moment.
    pub(super) fn perf_settle(&mut self, perf: &PerfFd) -> Option<Arc<Control>> {
        if perf.wide {
            crate::task::read_cpu_event(&perf.event);
            return None;
        }
        let thread = perf.thread.upgrade()?;
        self.own.unlock();
        thread.with_state(|_, _| ());
        self.own.lock();
        Some(thread)
    }

    pub(super) fn perf_read(&mut self, perf: &PerfFd, address: u64, length: u64) -> i64 {
        let thread = self.perf_settle(perf);
        let format = perf.format;
        let load = |v: &core::sync::atomic::AtomicU64| v.load(Ordering::Relaxed);
        let mut words: Vec<u64> = Vec::new();
        let times = |words: &mut Vec<u64>| {
            if format & FORMAT_ENABLED != 0 {
                words.push(load(&perf.event.time_enabled));
            }
            if format & FORMAT_RUNNING != 0 {
                words.push(load(&perf.event.time_running));
            }
        };
        let value = |words: &mut Vec<u64>, event: &Event| {
            if format & FORMAT_ID != 0 {
                words.push(event.id);
            }
            if format & FORMAT_LOST != 0 {
                words.push(0);
            }
        };
        if format & FORMAT_GROUP != 0 {
            let leader = perf.event.spec.leader;
            let group = match perf.wide {
                true => Some(crate::task::cpu_group(leader)),
                false => thread.map(|t| t.group(leader)),
            };
            let group = group.unwrap_or_else(|| alloc::vec![perf.event.clone()]);
            words.push(group.len() as u64);
            times(&mut words);
            for event in &group {
                if perf.wide {
                    crate::task::read_cpu_event(event);
                }
                words.push(load(&event.count));
                value(&mut words, event);
            }
        } else {
            words.push(load(&perf.event.count));
            times(&mut words);
            value(&mut words, &perf.event);
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        if length < bytes.len() as u64 {
            return ENOSPC;
        }
        if self.put(address, &bytes) != 0 { EFAULT } else { bytes.len() as i64 }
    }

    pub(super) fn perf_ioctl(&mut self, perf: &PerfFd, request: u64, argument: u64) -> i64 {
        let set = match request as u32 {
            0x2400 => Some(true),
            0x2401 => Some(false),
            0x2403 => None,
            0x8008_2407 => return self.put(argument, &perf.event.id.to_le_bytes()),
            0x4008_2404 => return self.perf_set_period(perf, argument),
            0x2405 => return self.perf_set_output(perf, argument as i32),
            _ => return EINVAL,
        };
        if perf.wide {
            crate::task::set_cpu_enabled(&perf.event, argument & 1 != 0, set);
            return 0;
        }
        match perf.thread.upgrade() {
            Some(thread) => {
                self.own.unlock();
                crate::task::set_enabled(&thread, &perf.event, argument & 1 != 0, set);
                self.own.lock();
                0
            }
            None => ESRCH,
        }
    }

    fn perf_set_period(&mut self, perf: &PerfFd, address: u64) -> i64 {
        let Some(value) = self.take::<8>(address).map(u64::from_le_bytes) else { return EFAULT };
        let kind = perf.event.spec.kind;
        if value == 0 || perf.event.period.load(Ordering::Relaxed) == 0 || matches!(kind, EventKind::Hardware(_)) {
            return EINVAL;
        }
        let Ok(value) = period(kind, value, false) else { return EINVAL };
        perf.event.period.store(value, Ordering::Relaxed);
        perf.event.due.store(0, Ordering::Relaxed);
        0
    }

    /// PERF_EVENT_IOC_SET_OUTPUT: samples go into the buffer of another event (-1: none).
    fn perf_set_output(&mut self, perf: &PerfFd, descriptor: i32) -> i64 {
        let ring = if descriptor == -1 {
            None
        } else {
            let Some(target) = self.perf_of(descriptor as u64) else { return EBADF };
            let ring = target.event.ring.lock().clone();
            if ring.is_none() || target.event.spec.cpu != perf.event.spec.cpu {
                return EINVAL;
            }
            ring
        };
        let old = core::mem::replace(&mut *perf.event.ring.lock(), ring);
        drop(old); // outside the lock
        0
    }

    /// The `fcntl` calls that say which signal an overflow sends; None for other calls.
    pub(super) fn perf_fcntl(&mut self, descriptor: u64, command: u64, argument: u64) -> Option<i64> {
        let perf = self.perf_of(descriptor)?;
        match command {
            // F_SETFL: O_ASYNC
            4 => perf.event.asynchronous.store(argument & 0o20000 != 0, Ordering::Relaxed),
            // F_SETSIG
            10 if argument <= 64 => perf.event.signal.store(argument as u32, Ordering::Relaxed),
            // F_SETOWN and F_SETOWN_EX: the signal goes to the thread that hit the breakpoint
            8 | 15 => {}
            _ => return None,
        }
        Some(0)
    }

    /// The debug exception of a breakpoint event: true if the thread goes on (maybe in a signal handler), or has
    /// ended (`ended`).
    pub(super) fn perf_breakpoint(&mut self, frame: &mut Frame, ended: &mut bool) -> bool {
        let Some(hits) = crate::task::breakpoint_hits() else { return false };
        frame.rflags |= 1 << 16; // RF: past an execution breakpoint
        frame.error = 0;
        for event in hits {
            let period = event.period.load(Ordering::Relaxed);
            if period != 0 && event.count.load(Ordering::Relaxed) % period != 0 {
                continue;
            }
            if let EventKind::Breakpoint { address, .. } = event.spec.kind
                && period != 0
            {
                crate::task::sample_hit(&event, frame, self.id, address);
            }
            if event.spec.sigtrap {
                *ended = !self.perf_trap(frame, &event);
                if *ended {
                    return true;
                }
            } else if event.asynchronous.load(Ordering::Relaxed) {
                let signal = match event.signal.load(Ordering::Relaxed) {
                    0 => 29, // SIGIO
                    signal => u64::from(signal),
                };
                self.own.targets.send(crate::task::current_tid(), signal);
            }
        }
        true
    }

    /// The `SIGTRAP` of `attr.sigtrap`; false if the program does not take it, which ends it.
    fn perf_trap(&mut self, frame: &mut Frame, event: &Event) -> bool {
        let action = self.handlers[5];
        let blocked = crate::task::blocked_signals();
        if action.handler <= 1 || blocked >> 4 & 1 != 0 {
            return false;
        }
        let EventKind::Breakpoint { address, .. } = event.spec.kind else { return true };
        let info = signals::Info {
            signal: 5,
            code: 6, // TRAP_PERF
            address,
            fault: true,
            perf: Some(event.spec.sig_data),
            ..signals::Info::default()
        };
        self.raise(frame, &info, action, blocked)
    }
}

/// What is settled before a fault is looked at. A program that ends: its thread just goes (a suspended one comes here
/// without having run an instruction). And what the events make of it: they count and sample page faults and take the
/// debug exception of a perf breakpoint of a Linux program. `Some`: that was all, with what `fault` returns.
pub(super) fn fault(p: &mut super::Process, frame: &mut Frame, address: u64) -> Option<bool> {
    let ending = p.own.exiting.load(Ordering::Acquire) || p.shared.kill.load(Ordering::Acquire) || p.stopped32();
    if ending && super::killed(frame) {
        return Some(true);
    }
    // a new traced thread that comes in at address 0 is no page fault of the program's
    if frame.vector == 14 && !(frame.rip == 0 && p.own.traced.load(Ordering::Acquire) != 0) {
        crate::task::count_fault(frame, p.id, address);
    }
    if frame.vector != 1 || p.windows || p.win16.is_some() {
        return None;
    }
    let mut ended = false;
    cpu::sti();
    p.own.lock();
    let taken = p.perf_breakpoint(frame, &mut ended);
    p.own.unlock();
    cpu::cli();
    if ended {
        super::end(128 + 5);
        return Some(true);
    }
    taken.then(|| super::killed(frame))
}
