//! Signals: actions, masks, sending, delivery and the 64 bit sigreturn. The mask belongs to the thread
//! (`task::blocked_signals`), the actions to the process.

use super::*;

/// The flags of a program that it owns: CF, PF, AF, ZF, SF, DF, OF. Never IF, IOPL, TF, NT, AC or VM.
pub(super) const USER_FLAGS: u64 = 0xCD5;
/// Cleared when a handler starts: direction, single step and resume flags.
pub(super) const HANDLER_CLEARS: u64 = 0x400 | 0x100 | 0x1_0000;

impl Process {
    /// The signals that wait for this thread and are not blocked. Cheap as long as none was sent.
    pub(super) fn ready_signals(&self) -> u64 {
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
            || self.ready_signals() != 0
    }

    /// Is another thread in `execve`, so that this one has to end?
    fn replaced(&self) -> bool {
        let execing = self.own.execing.load(Ordering::Acquire);
        execing != 0 && execing != task::current_tid()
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
            unsafe { (old as *mut SigAction).write_unaligned(current) }
        }
        if new != 0 {
            if !self.accessible(new, 32, false) {
                return EFAULT;
            }
            self.handlers[signal as usize] = unsafe { (new as *const SigAction).read_unaligned() };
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
            unsafe { (old as *mut u64).write_unaligned(blocked) }
        }
        if set != 0 {
            if !self.accessible(set, 8, false) {
                return EFAULT;
            }
            let set = unsafe { (set as *const u64).read_unaligned() };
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
        let found = match tgid {
            Some(pid) => self.process_of(pid).is_some_and(|own| own.targets.send(tid, signal)),
            None => {
                self.own.targets.send(tid, signal)
                    || self.shared.table.lock().iter().any(|(_, own)| own.targets.send(tid, signal))
            }
        };
        if found { 0 } else { ESRCH }
    }

    /// rt_sigreturn: back to what the signal interrupted. Returns the old rax.
    pub(super) fn sigreturn(&mut self, frame: &mut Frame) -> i64 {
        let at = frame.rsp;
        if !self.accessible(at, CONTEXT_WORDS * 8, false) {
            end(139);
            return 0;
        }
        let words: [u64; CONTEXT_WORDS as usize] =
            unsafe { (at as *const [u64; CONTEXT_WORDS as usize]).read_unaligned() };
        frame.saved.copy_from_slice(&words[..15]);
        frame.rip = words[15];
        frame.rsp = words[16];
        frame.rflags = words[17] & USER_FLAGS | 0x202;
        frame.vector = 0; // back with `iretq`: `sysretq` would lose rcx and r11 of an interrupted program
        task::set_blocked_signals(words[18] & !UNCATCHABLE);
        words[0..15][14] as i64
    }

    /// Sends the thread into a 64 bit handler; the context is kept on the user stack for sigreturn. The stack
    /// pointer is the program's and may leave no room (false).
    fn enter_handler(&mut self, frame: &mut Frame, signal: u64, action: SigAction) -> bool {
        // siginfo below the red zone, the context below that, then the return address: the restorer
        let room =
            self.handler_stack(frame.rsp, action.flags).checked_sub(128 + 128).map(|a| a & !15).and_then(|info| {
                let context = info.checked_sub(CONTEXT_WORDS * 8)? & !15;
                Some((info, context, context.checked_sub(8)?))
            });
        let Some((info, context, start)) =
            room.filter(|&(info, _, start)| self.accessible(start, info + 128 - start, true))
        else {
            return false;
        };
        let mut words = [0u64; CONTEXT_WORDS as usize];
        words[..15].copy_from_slice(&frame.saved);
        (words[15], words[16], words[17]) = (frame.rip, frame.rsp, frame.rflags);
        words[18] = task::blocked_signals();
        let mut siginfo = [0u64; 16];
        siginfo[0] = signal; // si_signo
        // SAFETY: the range was checked to be writable
        unsafe {
            (start as *mut u64).write_unaligned(action.restorer);
            (context as *mut [u64; CONTEXT_WORDS as usize]).write_unaligned(words);
            (info as *mut [u64; 16]).write_unaligned(siginfo);
        }
        frame.rip = action.handler;
        frame.rsp = start;
        frame.rflags &= !HANDLER_CLEARS;
        (frame.saved[9], frame.saved[10], frame.saved[11]) = (signal, info, context); // rdi, rsi, rdx
        true
    }
}

/// The same for a caller that already has its process: the scheduler is not
/// asked again, which on every system call would be a lock shared by all CPUs.
pub(super) fn killed_for(process: Option<&mut Process>, frame: &mut Frame) -> bool {
    let Some(p) = process else { return false };
    if p.shared.kill.load(Ordering::Acquire) {
        end(130);
        return true;
    }
    // another thread ended the program, or replaces it with another one
    if p.own.exiting.load(Ordering::Acquire) || p.replaced() {
        p.thread_exit(false, 0);
        task::exit_user();
        return true;
    }
    deliver(p, frame)
}

/// Runs the first waiting signal: ignores it, ends the program, or sends the thread into its handler.
fn deliver(p: &mut Process, frame: &mut Frame) -> bool {
    loop {
        let ready = p.ready_signals();
        if ready == 0 {
            return false;
        }
        let signal = ready.trailing_zeros() as u64 + 1;
        let Some(directed) = p.take_signal(1 << (signal - 1)) else { continue };
        let action = p.handlers[signal as usize];
        match action.handler {
            1 => continue,
            // SIGCHLD, SIGCONT, SIGURG, SIGWINCH are ignored by default
            0 if matches!(signal, 17 | 18 | 23 | 28) => continue,
            0 => {
                end(128 + signal as i32);
                return true;
            }
            _ => {
                let entered = if p.compat_root != 0 {
                    p.enter_handler32(frame, signal, action, directed)
                } else {
                    p.enter_handler(frame, signal, action)
                };
                if !entered {
                    end(139);
                    return true;
                }
                let mut blocked = task::blocked_signals() | action.mask;
                if action.flags & SA_NODEFER == 0 {
                    blocked |= 1 << (signal - 1);
                }
                task::set_blocked_signals(blocked & !UNCATCHABLE);
                if action.flags & SA_RESETHAND != 0 {
                    p.handlers[signal as usize] = SigAction::default();
                }
                return false;
            }
        }
    }
}
