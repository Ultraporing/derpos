//! `ptrace`: the records of traced threads, shared by the processes of one run, and the rule who may trace whom.
//! A tracee stops in its own context, in the kernel, on its way back to the program (`stop.rs`); the tracer reads and
//! writes its registers through `Control` and its memory through its page tables while it lies there (`request.rs`).
//!
//! Rights: a program can only ever name threads of its own run (the fork tree). Within it the rule is Linux's Yama
//! `ptrace_scope` 1: a descendant, a child that asked for it (`PTRACE_TRACEME`), or one that allowed the tracer with
//! `PR_SET_PTRACER`; never one that made itself undumpable, never a Windows program.

mod attach;
mod exec;
mod memory;
mod regs;
mod request;
mod stop;
mod wait;

use super::*;
use crate::sync::Lock;

pub(super) use exec::note_exec;
pub(super) use stop::{adopt, birth, syscall_enter};

/// PTRACE_O_*.
pub(super) const SYSGOOD: u32 = 1;
pub(super) const TRACE_FORK: u32 = 2;
pub(super) const TRACE_VFORK: u32 = 4;
pub(super) const TRACE_CLONE: u32 = 8;
pub(super) const TRACE_EXEC: u32 = 0x10;
pub(super) const TRACE_VFORK_DONE: u32 = 0x20;
pub(super) const TRACE_EXIT: u32 = 0x40;
pub(super) const EXIT_KILL: u32 = 0x10_0000;
const OPTIONS: u32 = 0x30_00FF;
/// PTRACE_EVENT_*.
pub(super) const EVENT_EXEC: u32 = 4;
pub(super) const EVENT_EXIT: u32 = 6;
pub(super) const EVENT_STOP: u32 = 128;
pub(super) const SIGKILL: u64 = 9;
pub(super) const SIGTRAP: u64 = 5;
pub(super) const SIGSTOP: u64 = 19;
/// `PR_SET_PTRACER_ANY`.
pub(super) const ANY_TRACER: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Mode {
    #[default]
    Run,
    Syscall,
    Step,
    /// `PTRACE_SYSEMU`: stop at the entry of a call and do not run it.
    Emulate,
    EmulateStep,
}

/// What a tracee that lies in a stop shows.
#[derive(Clone, Copy)]
pub(super) struct Stop {
    /// As `wait4` reports it.
    pub status: u32,
    pub info: [u8; 128],
    pub orig_rax: u64,
    pub fs: u64,
    pub gs: u64,
    pub blocked: u64,
    /// 0 none, 1 system call entry, 2 exit (`PTRACE_GET_SYSCALL_INFO`).
    pub call: u8,
    pub ip: u64,
    pub sp: u64,
    pub result: u64,
    pub args: [u64; 6],
    pub number: u64,
    /// A signal is about to act on the thread.
    pub signal: bool,
    /// FS and GS of a 32 bit thread.
    pub selectors: [u16; 2],
}

pub(super) struct State {
    pub tracer: u32,
    pub options: u32,
    pub seized: bool,
    pub mode: Mode,
    pub stop: Option<Stop>,
    /// `wait4` has told the tracer about this stop.
    pub reported: bool,
    /// The tracer let the thread go on, with this signal.
    pub resume: Option<u64>,
    pub detached: bool,
    /// `PTRACE_SETSIGINFO` changed what the signal says.
    pub new_info: bool,
    /// The number of the call the thread is in.
    pub in_call: Option<u64>,
    /// The number and the signal information as the last stop left them.
    pub chosen: u64,
    pub told: [u8; 128],
    /// Where a new thread was to start: it came in at address 0 to stop before its first instruction.
    pub start: Option<u64>,
    /// An event (fork, clone, exec) to report when the call is over.
    pub event: Option<(u32, u64)>,
    pub message: u64,
    /// `PTRACE_INTERRUPT` asked for a stop.
    pub interrupt: bool,
    pub attaching: bool, // the SIGSTOP of `PTRACE_ATTACH` is on its way
    pub listening: bool, // PTRACE_LISTEN: lies still until the next change
    pub stops: u32,      // the stops of its program it has seen
    /// The thread has ended: the status for the tracer's `wait4`.
    pub exited: Option<u32>,
}

impl State {
    pub fn new(tracer: u32, options: u32, seized: bool) -> State {
        State {
            tracer,
            options,
            seized,
            mode: Mode::Run,
            stop: None,
            reported: false,
            resume: None,
            detached: false,
            new_info: false,
            in_call: None,
            chosen: 0,
            told: [0; 128],
            start: None,
            event: None,
            message: 0,
            interrupt: false,
            listening: false,
            attaching: false,
            stops: 0,
            exited: None,
        }
    }
}

pub(super) struct Tracee {
    /// Its thread id; `execve` of a thread that is not the first one changes it.
    pub tid: AtomicU32,
    /// The process it belongs to.
    pub pid: u32,
    pub own: Arc<Own>,
    /// Is it a 32 bit program; `execve` may change that.
    pub compat: AtomicBool,
    pub state: Lock<State>,
}

impl Tracee {
    pub fn new(tid: u32, pid: u32, own: Arc<Own>, compat: bool, state: State) -> Tracee {
        let (tid, compat) = (AtomicU32::new(tid), AtomicBool::new(compat));
        Tracee { tid, pid, own, compat, state: Lock::new(state) }
    }

    pub fn tid(&self) -> u32 {
        self.tid.load(Ordering::Acquire)
    }

    pub fn compat(&self) -> bool {
        self.compat.load(Ordering::Acquire)
    }

    /// Does `pid`, as a call names it, mean this thread?
    pub fn is(&self, pid: i64) -> bool {
        pid == self.tid() as i64 || pid == self.pid as i64 && self.own.first.load(Ordering::Acquire) == self.tid()
    }
}

/// The traced threads of one run.
pub(super) type Table = Lock<Vec<Arc<Tracee>>>;

/// The record of the running thread, if it is traced. Cheap for a process nobody traces.
pub(super) fn mine(p: &Process) -> Option<Arc<Tracee>> {
    if p.own.traced.load(Ordering::Acquire) == 0 {
        return None;
    }
    let tid = task::current_tid();
    p.shared.trace.lock().iter().find(|t| t.tid() == tid && t.state.lock().exited.is_none()).cloned()
}

/// Enters a new record; false if the thread is traced already or the tracer is gone. A new thread's record (with
/// where it is to start) is entered in that case too, as one that nobody traces.
pub(super) fn enter(shared: &Shared, record: Tracee) -> bool {
    let tid = record.tid();
    let record = Arc::new(record);
    let mut list = shared.trace.lock();
    if list.iter().any(|t| t.tid() == tid && t.state.lock().exited.is_none()) {
        return false;
    }
    {
        let mut state = record.state.lock();
        // looked at under the list's lock: a tracer that ends later finds the record here (`thread_gone`)
        let table = shared.table.lock();
        let ending = |own: &Own| own.exiting.load(Ordering::Acquire) || own.ended.load(Ordering::Acquire);
        if !table.iter().any(|(id, own)| *id == state.tracer && !ending(own)) {
            if state.start.is_none() {
                return false;
            }
            (state.tracer, state.detached) = (0, true);
        }
    }
    record.own.traced.fetch_add(1, Ordering::AcqRel);
    list.push(record);
    true
}

/// Takes a record out of the table.
pub(super) fn forget(shared: &Shared, record: &Arc<Tracee>) {
    let mut list = shared.trace.lock();
    if let Some(at) = list.iter().position(|t| Arc::ptr_eq(t, record)) {
        list.remove(at);
        record.own.traced.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lets a tracee go: it runs on, untraced, with `signal`. One that has not reached its first instruction keeps its
/// record until it has (`trace_fault`).
pub(super) fn release(shared: &Shared, record: &Arc<Tracee>, signal: u64) {
    let starting = {
        let mut state = record.state.lock();
        (state.detached, state.resume) = (true, Some(signal));
        (state.mode, state.tracer) = (Mode::Run, 0);
        state.start.is_some()
    };
    if !starting {
        forget(shared, record);
    }
    task::wake(key(&**record));
}

/// The signal a tracee goes on with when its tracer ends: the one that was on its way, but not those that only
/// tracing made (the SIGSTOP of attaching, traps).
fn left_over(record: &Tracee) -> u64 {
    let state = record.state.lock();
    match state.stop {
        Some(stop) if stop.signal && !matches!(u64::from(stop.status >> 8 & 0x7F), SIGSTOP | SIGTRAP) => {
            u64::from(stop.status >> 8 & 0x7F)
        }
        _ => 0,
    }
}

/// The running thread ends (`thread_exit`, with `code` as the program's): the tracer is told, and if this is the last
/// thread of a tracer, its tracees go free (or die, with PTRACE_O_EXITKILL).
pub(super) fn thread_gone(p: &Process, last: bool, code: i32) {
    if let Some(record) = mine(p) {
        let tracer = record.state.lock().tracer;
        // the parent's own `wait4` reports the end of a child
        let child = p.own.first.load(Ordering::Acquire) == record.tid() && tracer == p.parent_id();
        // the first thread that another one's `execve` ends is no end to tell: its id lives on
        let replaced = record.tid() == p.id && p.replaced();
        if child || replaced {
            forget(&p.shared, &record);
        } else {
            let status = wait::ended_status(code);
            let mut state = record.state.lock();
            (state.exited, state.stop) = (Some(status), None);
        }
        task::wake(key(&p.shared.family));
    }
    if !last {
        return;
    }
    let held: Vec<Arc<Tracee>> = {
        let list = p.shared.trace.lock();
        list.iter().filter(|t| t.state.lock().tracer == p.id).cloned().collect()
    };
    for record in held {
        if record.state.lock().options & EXIT_KILL != 0 {
            record.own.targets.send(record.tid(), SIGKILL);
        }
        // one that leaves before its own SIGSTOP has arrived takes it back (Linux would leave the program stopped)
        if core::mem::take(&mut record.state.lock().attaching) {
            record.own.targets.drop_signal(record.tid(), SIGSTOP);
        }
        let signal = left_over(&record);
        release(&p.shared, &record, signal);
    }
}
