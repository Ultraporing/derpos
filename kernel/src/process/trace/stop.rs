//! The tracee's side: where a traced thread stops (a signal on its way, a system call, an event, a new thread, a
//! CPU exception) and what it does with the answer. Nothing here runs with the process lock held on entry.

use super::*;
use crate::cpu::Frame;
use crate::process::job;
use crate::process::signals::After;
use crate::process::signals::Info;

const TRAP_FLAG: u64 = 1 << 8;
const RESUME_FLAG: u64 = 1 << 16;
const EVENT_FORK: u32 = 1;
const EVENT_VFORK: u32 = 2;
const EVENT_CLONE: u32 = 3;
const EVENT_VFORK_DONE: u32 = 5;
const CLONE_VFORK: u64 = 0x4000;
const TRAP_BRKPT: i32 = 1;
const TRAP_TRACE: i32 = 2;
const TRAP_HWBKPT: i32 = 4;

/// What a stop is about.
pub(super) struct Report {
    pub status: u32,
    pub info: [u8; 128],
    pub orig_rax: u64,
    pub call: u8,
    pub message: u64,
    pub signal: bool,
}

/// The status `wait4` gives for a stop with `signal`, and for an event.
fn stopped_with(signal: u64) -> u32 {
    (signal as u32) << 8 | 0x7F
}

fn event_status(event: u32, signal: u64) -> u32 {
    event << 16 | stopped_with(signal)
}

fn trap_info(signal: u64, code: i32) -> [u8; 128] {
    Info { signal, code, ..Info::default() }.bytes(true)
}

/// What `PTRACE_SETSIGINFO` wrote, for the handler.
fn from_bytes(signal: u64, bytes: &[u8; 128]) -> Info {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let address = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let (code, fault) = (word(8) as i32, word(8) as i32 > 0);
    Info { signal, code, pid: word(16), status: word(24), address, fault, ..Info::default() }
}

/// The arguments of the call in `frame`, in the order of the program's ABI.
fn arguments(frame: &Frame, compat: bool) -> [u64; 6] {
    let order: [usize; 6] = if compat { [13, 12, 11, 10, 9, 8] } else { [9, 10, 11, 5, 7, 6] };
    order.map(|i| if compat { frame.saved[i] as u32 as u64 } else { frame.saved[i] })
}

impl Process {
    /// Lies still until the tracer lets the thread go on; returns the signal it goes on with (0: none). The registers
    /// the tracer set are in `frame` then.
    pub(super) fn trace_stop(&mut self, record: &Arc<Tracee>, frame: &mut Frame, report: Report) -> u64 {
        let interrupts = cpu::interrupts_enabled();
        cpu::sti();
        let tracer = {
            let mut state = record.state.lock();
            if state.detached {
                return 0;
            }
            let compat = record.compat;
            state.stop = Some(Stop {
                status: report.status,
                info: report.info,
                orig_rax: report.orig_rax,
                fs: task::fs_base(),
                gs: cpu::gs_base_now(),
                blocked: task::blocked_signals(),
                call: report.call,
                ip: frame.rip,
                sp: frame.rsp,
                result: frame.saved[14],
                args: arguments(frame, compat),
                number: report.orig_rax,
                signal: report.signal,
            });
            (state.reported, state.resume, state.new_info, state.listening) = (false, None, false, false);
            state.message = report.message;
            state.tracer
        };
        self.tell_tracer(tracer);
        let resumed = loop {
            // left in place until the stop is gone, so that nobody takes the thread for stopped meanwhile
            if let Some(signal) = record.state.lock().resume {
                break Some(signal);
            }
            if self.dying() {
                break None;
            }
            self.listen_on(&record, tracer);
            task::wait(key(&**record), 2);
        };
        // the tracer reads this thread's memory and registers under this lock
        self.own.lock();
        let (stop, mode) = {
            let mut state = record.state.lock();
            let stop = state.stop.take();
            state.resume = None;
            if let Some(stop) = stop {
                (state.chosen, state.told) = (stop.orig_rax, stop.info);
            }
            (stop, state.mode)
        };
        self.own.unlock();
        if let Some(stop) = stop.filter(|_| resumed.is_some()) {
            task::set_fs_base(stop.fs);
            task::set_gs_base(stop.gs);
            task::set_blocked_signals(stop.blocked & !UNCATCHABLE);
        }
        task::apply_forced(frame);
        frame.rflags &= !TRAP_FLAG;
        if matches!(mode, Mode::Step | Mode::EmulateStep) && resumed.is_some() {
            frame.rflags |= TRAP_FLAG;
            if frame.vector == cpu::SYSCALL_MARK as u64 {
                frame.vector = 0x81; // `iretq` keeps the trap flag as it is
            }
        }
        if !interrupts {
            cpu::cli();
        }
        resumed.unwrap_or(0)
    }

    /// A thread that lies in `PTRACE_LISTEN` reports again when `SIGCONT` comes or the tracer interrupts it.
    fn listen_on(&self, record: &Arc<Tracee>, tracer: u32) {
        let going_on = self.own.stopped.load(Ordering::Acquire) == 0;
        {
            let mut state = record.state.lock();
            if !state.listening || !(going_on || state.interrupt) {
                return;
            }
            (state.listening, state.interrupt, state.reported) = (false, false, false);
            if let Some(stop) = state.stop.as_mut() {
                stop.status = event_status(EVENT_STOP, SIGTRAP);
            }
        }
        self.tell_tracer(tracer);
    }

    /// Must a stopped thread go: the program is killed or ends, another thread replaces it, or SIGKILL is there.
    fn dying(&self) -> bool {
        let killed = (self.own.pending.load(Ordering::Acquire) | self.own.targets.of(task::current_tid()))
            & 1 << (SIGKILL - 1)
            != 0;
        killed
            || self.shared.kill.load(Ordering::Acquire)
            || self.own.exiting.load(Ordering::Acquire)
            || self.replaced()
            || self.stopped32()
    }

    fn tell_tracer(&self, tracer: u32) {
        let found = self.shared.table.lock().iter().find(|(id, _)| *id == tracer).map(|(_, own)| own.clone());
        if let Some(own) = found {
            own.pending.fetch_or(1 << (sigfault::SIGCHLD - 1), Ordering::AcqRel);
        }
        task::wake(key(&self.shared.family)); // wait4
    }

    /// A signal is about to act on a traced thread. Returns the signal that does (0: the tracer took it away) and
    /// what it says if the tracer changed that. A call that was to start again does not if the tracer moved the
    /// thread or changed what the call returns; it starts the call of `orig_rax`, or none for -1.
    pub(in crate::process) fn trace_signal(
        &mut self,
        frame: &mut Frame,
        info: &Info,
        after: &mut After,
    ) -> (u64, Option<Info>) {
        let Some(record) = mine(self) else { return (info.signal, None) };
        let signal = info.signal;
        if signal == SIGKILL {
            return (signal, None);
        }
        let interrupted = signal == SIGSTOP && core::mem::take(&mut record.state.lock().interrupt);
        let status = if interrupted { event_status(EVENT_STOP, SIGTRAP) } else { stopped_with(signal) };
        let orig_rax = after.restart.or(after.quiet).unwrap_or(u64::MAX);
        let (ip, result) = (frame.rip, frame.saved[14]);
        if signal == SIGSTOP {
            record.state.lock().attaching = false;
        }
        let report = Report { status, info: info.bytes(true), orig_rax, call: 0, message: 0, signal: !interrupted };
        let next = self.trace_stop(&record, frame, report);
        if orig_rax != u64::MAX {
            let (chosen, gone) = {
                let state = record.state.lock();
                (state.chosen, state.detached)
            };
            let none = if record.compat { chosen as u32 == u32::MAX } else { chosen == u64::MAX };
            if frame.rip != ip || frame.saved[14] != result || !gone && none {
                (after.restart, after.quiet) = (None, None);
            } else if !gone {
                after.restart = after.restart.map(|_| chosen);
                after.quiet = after.quiet.map(|_| chosen);
            }
        }
        if interrupted || next > 64 {
            return (0, None);
        }
        let replaced = if next != signal {
            Some(Info { signal: next, pid: record.state.lock().tracer, ..Info::default() })
        } else {
            let state = record.state.lock();
            state.new_info.then(|| from_bytes(signal, &state.told))
        };
        (next, replaced)
    }

    /// The stop of a traced thread whose program a stop signal stopped. A tracer that took the thread with
    /// `PTRACE_SEIZE` may leave it lying with `PTRACE_LISTEN`; what it resumes it with counts for nothing.
    pub(in crate::process) fn trace_group_stop(&mut self, frame: &mut Frame, signal: u64) {
        let Some(record) = mine(self) else { return };
        let stops = self.own.stops.load(Ordering::Acquire);
        let seized = {
            let mut state = record.state.lock();
            if core::mem::replace(&mut state.stops, stops) == stops {
                return;
            }
            state.seized
        };
        // a tracer that attached the old way tells this stop from the signal's by GETSIGINFO failing
        let (status, info) = if seized {
            (event_status(EVENT_STOP, signal), trap_info(SIGTRAP, (EVENT_STOP << 8 | SIGTRAP as u32) as i32))
        } else {
            (stopped_with(signal), [0; 128])
        };
        let report = Report { status, info, orig_rax: u64::MAX, call: 0, message: 0, signal: false };
        self.trace_stop(&record, frame, report);
    }

    /// A thread that was sent into its handler while being stepped stops at the handler's first instruction.
    pub(in crate::process) fn trace_handler_entered(&mut self, frame: &mut Frame) {
        let Some(record) = mine(self) else { return };
        if matches!(record.state.lock().mode, Mode::Step | Mode::EmulateStep) {
            self.trace_trap(&record, frame, TRAP_BRKPT, u64::MAX);
        }
    }

    fn trace_trap(&mut self, record: &Arc<Tracee>, frame: &mut Frame, code: i32, orig_rax: u64) {
        let status = stopped_with(SIGTRAP);
        let report = Report { status, info: trap_info(SIGTRAP, code), orig_rax, call: 0, message: 0, signal: false };
        let next = self.trace_stop(record, frame, report);
        if next != 0 && next <= 64 {
            self.own.targets.send(record.tid, next);
        }
    }

    /// An event stop; the thread goes on with whatever signal the tracer gives.
    pub(super) fn trace_event(&mut self, record: &Arc<Tracee>, frame: &mut Frame, event: u32, message: u64, nr: u64) {
        let info = trap_info(SIGTRAP, (event << 8 | SIGTRAP as u32) as i32);
        let report =
            Report { status: event_status(event, SIGTRAP), info, orig_rax: nr, call: 0, message, signal: false };
        let next = self.trace_stop(record, frame, report);
        if next != 0 && next <= 64 {
            self.own.targets.send(record.tid, next);
        }
    }

    /// The end of a system call of a traced thread: the event it made, then the exit stop or the trap of a step.
    pub(in crate::process) fn trace_syscall_exit(&mut self, frame: &mut Frame) {
        let Some(record) = mine(self) else { return };
        let (call, event) = {
            let mut state = record.state.lock();
            (state.in_call.take(), state.event.take())
        };
        if let Some((event, message)) = event {
            let number = call.unwrap_or(u64::MAX);
            self.trace_event(&record, frame, event, message, number);
            if event == EVENT_VFORK && record.state.lock().options & TRACE_VFORK_DONE != 0 {
                self.trace_event(&record, frame, EVENT_VFORK_DONE, message, number);
            }
        }
        let Some(number) = call else { return };
        let (mode, options) = {
            let state = record.state.lock();
            (state.mode, state.options)
        };
        match mode {
            Mode::Syscall => {
                let signal = SIGTRAP | if options & SYSGOOD != 0 { 0x80 } else { 0 };
                let info = trap_info(SIGTRAP, signal as i32);
                let report =
                    Report { status: stopped_with(signal), info, orig_rax: number, call: 2, message: 0, signal: false };
                let next = self.trace_stop(&record, frame, report);
                if next != 0 && next <= 64 {
                    self.own.targets.send(record.tid, next);
                }
            }
            Mode::Step | Mode::EmulateStep => {
                frame.rflags &= !TRAP_FLAG;
                self.trace_trap(&record, frame, TRAP_BRKPT, number);
            }
            Mode::Run | Mode::Emulate => {}
        }
    }

    /// A CPU exception of a traced thread, before the program's handler or the end. `Some(false)`: the tracer dealt
    /// with it and the thread goes on. `None`: it takes its course.
    pub(in crate::process) fn trace_fault(&mut self, frame: &mut Frame, address: u64) -> Option<bool> {
        let record = mine(self)?;
        // a new thread that was made to stop before its first instruction
        let start = if frame.rip == 0 { record.state.lock().start.take() } else { None };
        if let Some(start) = start {
            self.own.lock(); // until its maker has finished
            self.own.unlock();
            (frame.rip, frame.error) = (start, 0);
            if record.state.lock().detached {
                forget(&self.shared, &record);
                return Some(false);
            }
            let seized = record.state.lock().seized;
            let (status, signal) =
                if seized { (event_status(EVENT_STOP, SIGTRAP), SIGTRAP) } else { (stopped_with(SIGSTOP), SIGSTOP) };
            let report =
                Report { status, info: trap_info(signal, 0), orig_rax: u64::MAX, call: 0, message: 0, signal: false };
            let next = self.trace_stop(&record, frame, report);
            if next != 0 && next <= 64 && !job::stops(next) {
                self.own.targets.send(record.tid, next);
            }
            return Some(false);
        }
        let (signal, mut code) = sigfault::signal_of(frame.vector, frame.error);
        if frame.vector == 1 {
            let status = task::watches(None).map_or(0, |w| w.status);
            code = if status & 1 << 14 != 0 { TRAP_TRACE } else { TRAP_HWBKPT };
            frame.rflags &= !TRAP_FLAG;
            frame.rflags |= RESUME_FLAG; // past an execution breakpoint
        }
        let (at, fault) = match frame.vector {
            14 => (address, true),
            0 | 1 | 6 | 7 | 16 | 19 => (frame.rip, true),
            _ => (0, true),
        };
        let trap = [frame.vector, frame.error, if frame.vector == 14 { address } else { 0 }];
        let info = Info { signal, code, address: at, fault, trap, ..Info::default() };
        frame.error = 0; // the way back takes this slot for a flag to clear
        let report = Report {
            status: stopped_with(signal),
            info: info.bytes(true),
            orig_rax: u64::MAX,
            call: 0,
            message: 0,
            signal: false,
        };
        let next = self.trace_stop(&record, frame, report);
        if next == signal {
            frame.error = trap[1];
            return None;
        }
        if next != 0 && next <= 64 && !job::stops(next) {
            self.own.targets.send(record.tid, next);
        }
        Some(false)
    }

    /// The exit stop of `PTRACE_O_TRACEEXIT`, before the thread ends with `code`.
    pub(in crate::process) fn trace_exit(&mut self, frame: &mut Frame, code: i32) {
        let Some(record) = mine(self) else { return };
        if record.state.lock().options & TRACE_EXIT != 0 {
            let status = u64::from(wait::ended_status(code));
            self.trace_event(&record, frame, EVENT_EXIT, status, u64::MAX);
        }
    }
}

/// The entry of a system call of a traced thread. True: the call is not to run (the tracer skipped it, or
/// emulates it); what is in rax then is its result.
pub fn syscall_enter(p: &mut Process, frame: &mut Frame, compat: bool) -> bool {
    let Some(record) = mine(p) else { return false };
    let number = frame.saved[14];
    let (mode, options) = {
        let mut state = record.state.lock();
        state.in_call = Some(number);
        (state.mode, state.options)
    };
    let emulate = matches!(mode, Mode::Emulate | Mode::EmulateStep);
    if mode != Mode::Syscall && !emulate {
        return false;
    }
    let signal = SIGTRAP | if options & SYSGOOD != 0 { 0x80 } else { 0 };
    frame.saved[14] = if compat { -38i64 as u32 as u64 } else { -38i64 as u64 }; // ENOSYS, as Linux shows it
    record.state.lock().chosen = number; // until a stop has been: the tracer may be gone before it
    let info = trap_info(SIGTRAP, signal as i32);
    let status = stopped_with(signal);
    let report = Report { status, info, orig_rax: number, call: 1, message: 0, signal: false };
    let next = p.trace_stop(&record, frame, report);
    if next != 0 && next <= 64 {
        p.own.targets.send(record.tid, next);
    }
    if p.dying() {
        return true;
    }
    // the tracer may have changed the number; one that is gone emulates nothing
    let (chosen, gone) = {
        let state = record.state.lock();
        (state.chosen, state.detached)
    };
    if emulate && !gone {
        record.state.lock().in_call = None;
        return true;
    }
    record.state.lock().in_call = (!gone).then_some(chosen);
    if chosen as u32 == u32::MAX {
        return true; // skipped: what the tracer left in the result register
    }
    frame.saved[14] = chosen;
    false
}

/// What a new thread or process of a traced thread needs, decided before it is made.
pub struct Born {
    tracer: u32,
    options: u32,
    seized: bool,
    start: u64,
    event: u32,
}

/// Is the thread that `fork` or `clone` is about to make traced too? Then it is made to start at address 0, where
/// it stops before it runs. `frame` holds the call's registers.
pub fn birth(p: &Process, first: &mut Frame, frame: &Frame) -> Option<Born> {
    let record = mine(p)?;
    let (tracer, options, seized, call) = {
        let state = record.state.lock();
        (state.tracer, state.options, state.seized, state.in_call)
    };
    // the call's number in the thread's ABI: clone has the flags, fork and vfork none
    let (vfork, flags) = match (record.compat, call.unwrap_or(frame.saved[14])) {
        (false, 56) => (false, frame.saved[9]),
        (true, 120) => (false, frame.saved[13]),
        (false, 58) | (true, 190) => (true, 17),
        _ => (false, 17), // SIGCHLD
    };
    let (option, event) = if vfork || flags & CLONE_VFORK != 0 {
        (TRACE_VFORK, EVENT_VFORK)
    } else if flags & 0xFF != 17 {
        (TRACE_CLONE, EVENT_CLONE)
    } else {
        (TRACE_FORK, EVENT_FORK)
    };
    if options & option == 0 {
        return None;
    }
    let start = first.rip;
    first.rip = 0;
    Some(Born { tracer, options, seized, start, event })
}

/// The new thread `tid` of process `pid` (`own`) is the tracer's too; the maker reports it when its call is over.
pub fn adopt(p: &Process, born: Option<Born>, tid: u32, pid: u32, own: Arc<Own>) {
    let Some(born) = born else { return };
    let message = if born.event == EVENT_CLONE { u64::from(tid) } else { u64::from(pid) };
    let mut state = State::new(born.tracer, born.options, born.seized);
    state.start = Some(born.start);
    enter(&p.shared, Tracee { tid, pid, own, compat: p.compat_root != 0, state: Lock::new(state) });
    if let Some(record) = mine(p) {
        record.state.lock().event = Some((born.event, message));
    }
}

/// `execve` replaced the program of a traced thread: an event, or (for one that was not seized) a SIGTRAP. Its
/// breakpoints belonged to the old program.
pub fn note_exec(p: &Process) {
    let Some(record) = mine(p) else { return };
    if let Some(control) = task::control(None) {
        task::set_control_watches(&control, Default::default());
    }
    let mut state = record.state.lock();
    if state.options & TRACE_EXEC != 0 {
        state.event = Some((EVENT_EXEC, u64::from(record.tid)));
    } else if !state.seized {
        drop(state);
        p.own.targets.send(record.tid, SIGTRAP);
    }
}
