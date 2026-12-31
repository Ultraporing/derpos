//! Signals: actions, masks, sending, delivery and the 64 bit sigreturn. The mask belongs to the thread
//! (`task::blocked_signals`), the actions to the process.

use super::sigfault::SIGCHLD;
use super::*;

/// The flags of a program that it owns: CF, PF, AF, ZF, SF, DF, OF, AC. Never IF, IOPL, TF, NT or VM.
pub(super) const USER_FLAGS: u64 = 0x4_0CD5;
/// Cleared when a handler starts: direction, single step and resume flags.
pub(super) const HANDLER_CLEARS: u64 = 0x400 | 0x100 | 0x1_0000;

const SI_TKILL: i32 = -6;
pub(super) const SI_KERNEL: i32 = 128;
const SA_RESTART: u64 = 0x1000_0000;

/// What a signal tells its handler: `siginfo_t` and the trap fields of the saved context.
#[derive(Default)]
pub(super) struct Info {
    pub signal: u64,
    pub code: i32,
    pub pid: u32,
    pub status: u32,
    pub address: u64,
    pub fault: bool,       // `address` is in the siginfo, not the sender
    pub trap: [u64; 3],    // vector, error code, CR2
    pub perf: Option<u64>, // TRAP_PERF: the event's `sig_data`
}

impl Info {
    /// `siginfo_t`: signal, errno, code, then the union, which starts at 16 for 64 bit programs and at 12 for
    /// 32 bit ones.
    pub fn bytes(&self, wide: bool) -> [u8; 128] {
        let mut bytes = [0u8; 128];
        bytes[..4].copy_from_slice(&(self.signal as u32).to_le_bytes());
        bytes[8..12].copy_from_slice(&self.code.to_le_bytes());
        let union = if wide { 16 } else { 12 };
        if self.fault {
            let width = if wide { 8 } else { 4 };
            bytes[union..union + width].copy_from_slice(&self.address.to_le_bytes()[..width]);
            if let Some(data) = self.perf {
                // si_perf_data, then si_perf_type: PERF_TYPE_BREAKPOINT
                bytes[union + width..union + 2 * width].copy_from_slice(&data.to_le_bytes()[..width]);
                bytes[union + 2 * width..][..4].copy_from_slice(&5u32.to_le_bytes());
            }
        } else {
            bytes[union..union + 4].copy_from_slice(&self.pid.to_le_bytes());
            bytes[union + 8..union + 12].copy_from_slice(&self.status.to_le_bytes());
        }
        bytes
    }
}

/// What a system call leaves for the delivery behind it.
#[derive(Default, Clone, Copy)]
pub(super) struct After {
    pub restart: Option<u64>, // the call gave up for a signal and may start again: its number
    /// The same for a call that starts again only if no handler runs (a wait with a time or a mask of its own).
    pub quiet: Option<u64>,
    pub restore: Option<u64>, // the mask that `rt_sigsuspend` replaced
}

impl Process {
    /// The signals that wait for this thread and are not blocked. Cheap as long as none was sent.
    pub(super) fn ready_signals(&self) -> u64 {
        if self.own.alarm.load(Ordering::Relaxed) != 0 {
            self.ring();
        }
        let shared = self.own.pending.load(Ordering::Acquire);
        let directed = self.own.targets.any();
        if shared == 0 && !directed {
            return 0;
        }
        let own = if directed { self.own.targets.of(task::current_tid()) } else { 0 };
        (shared | own) & !task::blocked_signals()
    }

    /// Takes a waiting signal: `Some(true)` if it was sent to this thread, `None` if another thread took it first.
    pub(super) fn take_signal(&self, bit: u64) -> Option<bool> {
        if self.own.targets.any() && self.own.targets.take(task::current_tid(), bit) {
            return Some(true);
        }
        (self.own.pending.fetch_and(!bit, Ordering::AcqRel) & bit != 0).then_some(false)
    }

    /// Must a waiting system call give up: the program is being killed or ended, another thread is replacing it, or a
    /// signal is waiting.
    pub(super) fn interrupted(&self) -> bool {
        self.shared.kill.load(Ordering::Acquire)
            || self.own.exiting.load(Ordering::Acquire)
            || self.replaced()
            || self.stopped32()
            || self.winx.wait_closed()
            || self.waking_signals() != 0
    }

    /// Is another thread in `execve`, so that this one has to end?
    pub(super) fn replaced(&self) -> bool {
        let execing = self.own.execing.load(Ordering::Acquire);
        execing != 0 && execing != task::current_tid()
    }

    /// `SA_NOCLDSTOP`: no SIGCHLD for children that stop or go on.
    pub(super) fn note_child_stops(&self, signal: u64) {
        if signal == sigfault::SIGCHLD {
            let quiet = self.handlers[signal as usize].flags & 1 != 0;
            self.own.no_child_stop.store(quiet, Ordering::Release);
        }
    }

    /// rt_sigaction.
    pub(super) fn sigaction(&mut self, signal: u64, new: u64, old: u64) -> i64 {
        if !(1..=64).contains(&signal) || (new != 0 && UNCATCHABLE >> (signal - 1) & 1 != 0) {
            return EINVAL;
        }
        let current = self.handlers[signal as usize];
        if old != 0 {
            if !self.accessible(old, 32, true) {
                return EFAULT;
            }
            usercopy::write(old, current);
        }
        if new != 0 {
            if !self.accessible(new, 32, false) {
                return EFAULT;
            }
            self.handlers[signal as usize] = usercopy::read(new);
            self.note_child_stops(signal);
        }
        0
    }

    /// rt_sigprocmask: how 0 blocks, 1 unblocks, 2 sets.
    pub(super) fn sigprocmask(&mut self, how: u64, set: u64, old: u64) -> i64 {
        let blocked = task::blocked_signals();
        if old != 0 {
            if !self.accessible(old, 8, true) {
                return EFAULT;
            }
            usercopy::write(old, blocked);
        }
        if set != 0 {
            if !self.accessible(set, 8, false) {
                return EFAULT;
            }
            let set = usercopy::read::<u64>(set);
            let new = match how {
                0 => blocked | set,
                1 => blocked & !set,
                2 => set,
                _ => return EINVAL,
            };
            task::set_blocked_signals(new & !UNCATCHABLE);
        }
        0
    }

    /// The process with this id, among those of the running program.
    fn process_of(&self, pid: i64) -> Option<Arc<Own>> {
        if pid == self.id as i64 {
            return Some(self.own.clone());
        }
        self.shared.table.lock().iter().find(|(id, _)| *id as i64 == pid).map(|(_, own)| own.clone())
    }

    /// kill: the signal is queued for the process.
    pub(super) fn send_signal(&self, pid: i64, signal: u64) -> i64 {
        if signal > 64 {
            return EINVAL;
        }
        match self.process_of(if pid <= 0 { self.id as i64 } else { pid }) {
            Some(own) if own.live.load(Ordering::Acquire) != 0 => {
                if signal != 0 {
                    if own.job_signal(signal) {
                        own.report_change(pid.max(0) as u32, job::CONTINUED);
                        task::wake(key(&self.shared.family));
                    }
                    own.pending.fetch_or(1 << (signal - 1), Ordering::AcqRel);
                }
                0
            }
            _ => ESRCH,
        }
    }

    /// tkill (no `tgid`) and tgkill: the signal is queued for one thread.
    pub(super) fn send_thread_signal(&self, tgid: Option<i64>, tid: i64, signal: u64) -> i64 {
        if signal > 64 || tid <= 0 || tgid.is_some_and(|g| g <= 0) {
            return EINVAL;
        }
        let Ok(tid) = u32::try_from(tid) else { return ESRCH };
        let owner = |own: &Arc<Own>| own.targets.send(tid, 0).then(|| own.clone());
        let found = match tgid {
            Some(pid) => self.process_of(pid).and_then(|own| owner(&own).map(|own| (pid as u32, own))),
            None => {
                let table = self.shared.table.lock();
                table.iter().find_map(|(id, own)| owner(own).map(|own| (*id, own)))
            }
        };
        let found = found.is_some_and(|(id, own)| {
            if signal != 0 && own.job_signal(signal) {
                own.report_change(id, job::CONTINUED);
                task::wake(key(&self.shared.family));
            }
            own.targets.send(tid, signal)
        });
        if found { 0 } else { ESRCH }
    }

    /// What a handler is told about the signal it is about to get.
    fn info_of(&self, signal: u64, directed: bool) -> Info {
        let mut info = Info { signal, ..Info::default() };
        if signal == SIGCHLD {
            let child = self.own.child_gone.load(Ordering::Acquire);
            let code = child as u32 as i32;
            info.pid = (child >> 32) as u32;
            if (-0x1_0000..0).contains(&code) {
                job::told(&mut info, code);
            } else {
                (info.code, info.status) = match super::wait::ended_by(code) {
                    Some(signal) => (2, signal),     // CLD_KILLED
                    None => (1, code as u32 & 0xFF), // CLD_EXITED
                };
            }
        } else if directed {
            (info.code, info.pid) = (SI_TKILL, self.id);
        }
        info
    }

    /// Sends the thread into the handler of `info.signal`; `mask` is what `sigreturn` brings back. False if its
    /// stack has no room.
    pub(super) fn raise(&mut self, frame: &mut Frame, info: &Info, action: SigAction, mask: u64) -> bool {
        let entered = if self.compat_root != 0 {
            self.enter_handler32(frame, info, action, mask)
        } else {
            self.enter_handler(frame, info, action, mask)
        };
        if !entered {
            return false;
        }
        let mut blocked = task::blocked_signals() | action.mask;
        if action.flags & SA_NODEFER == 0 {
            blocked |= 1 << (info.signal - 1);
        }
        task::set_blocked_signals(blocked & !UNCATCHABLE);
        if action.flags & SA_RESETHAND != 0 {
            self.handlers[info.signal as usize] = SigAction::default();
        }
        true
    }
}

/// The same for a caller that already has its process: the scheduler is not
/// asked again, which on every system call would be a lock shared by all CPUs.
pub(super) fn killed_for(process: Option<&mut Process>, frame: &mut Frame, after: After) -> bool {
    let Some(p) = process else { return false };
    if p.own.traced.load(Ordering::Acquire) != 0 {
        p.trace_syscall_exit(frame); // the exit stop, after whatever the call made
    }
    if p.shared.kill.load(Ordering::Acquire) {
        end(130);
        return true;
    }
    // another thread ended the program, or replaces it with another one
    // or a 32 bit Windows program ends, and this is not the thread that ends it
    if p.own.exiting.load(Ordering::Acquire) || p.replaced() || p.stopped32() {
        p.thread_exit(false, 0);
        task::exit_user();
        return true;
    }
    p.hold_while_stopped(frame);
    deliver(p, frame, after)
}

/// Runs the first waiting signal: ignores it, ends the program, or sends the thread into its handler.
fn deliver(p: &mut Process, frame: &mut Frame, mut after: After) -> bool {
    loop {
        let ready = p.ready_signals();
        if ready == 0 {
            break;
        }
        let mut signal = ready.trailing_zeros() as u64 + 1;
        let Some(directed) = p.take_signal(1 << (signal - 1)) else { continue };
        let mut traced_info = None;
        if p.own.traced.load(Ordering::Acquire) != 0 {
            // a traced thread stops; the tracer takes the signal away, lets it through or gives another one
            let (next, told) = p.trace_signal(frame, &p.info_of(signal, directed), &mut after);
            if next == 0 {
                continue;
            }
            if next != signal && task::blocked_signals() >> (next - 1) & 1 != 0 {
                p.own.targets.send(task::current_tid(), next);
                continue;
            }
            (signal, traced_info) = (next, told);
        }
        let action = p.handlers[signal as usize];
        match action.handler {
            1 => continue,
            0 if super::sigfault::ignored_by_default(signal) => continue,
            // a traced thread reports the stop to its tracer there
            0 if job::stops(signal) => {
                p.stop_program(signal);
                p.hold_while_stopped(frame);
            }
            0 => {
                if signal != trace::SIGKILL {
                    p.trace_exit(frame, 128 + signal as i32);
                }
                end(128 + signal as i32);
                return true;
            }
            _ => {
                let info = traced_info.unwrap_or_else(|| p.info_of(signal, directed));
                // the handler returns to the system call instruction, with the call's number back in rax
                if let Some(number) = after.restart.filter(|_| action.flags & SA_RESTART != 0) {
                    frame.saved[14] = number;
                    frame.rip = frame.rip.wrapping_sub(2); // `syscall` and `int 0x80`
                }
                p.left_over(); // the call is over: its wait is not taken up again
                let mask = after.restore.unwrap_or_else(task::blocked_signals);
                if !p.raise(frame, &info, action, mask) {
                    end(139);
                    return true;
                }
                p.trace_handler_entered(frame);
                return false;
            }
        }
    }
    // no handler ran (the signal was ignored, only stopped the program, or a tracer took it): the call starts again
    match after.restart.or(after.quiet).filter(|_| frame.saved[14] as u32 == EINTR as u32) {
        Some(number) => {
            frame.saved[14] = number;
            frame.rip = frame.rip.wrapping_sub(2);
        }
        None => {
            p.left_over();
        }
    }
    if let Some(mask) = after.restore {
        task::set_blocked_signals(mask);
    }
    false
}
