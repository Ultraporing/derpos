//! Signals: actions, masks, sending, delivery and sigreturn.

use super::*;

impl Process {
    /// Standard input: waits for a line typed in the terminal.
    /// Must a waiting system call give up: the program is being killed or ended, or a signal is waiting.
    pub(super) fn interrupted(&self) -> bool {
        self.shared.kill.load(Ordering::Acquire)
            || self.own.exiting.load(Ordering::Acquire)
            || self.own.pending.load(Ordering::Acquire) & !self.own.blocked.load(Ordering::Acquire) != 0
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
        let blocked = self.own.blocked.load(Ordering::Acquire);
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
            let set = unsafe { (set as *const u64).read_unaligned() } & !UNCATCHABLE;
            let new = match how {
                0 => blocked | set,
                1 => blocked & !set,
                2 => set,
                _ => return EINVAL,
            };
            self.own.blocked.store(new, Ordering::Release);
        }
        0
    }

    /// kill, tkill and tgkill: the signal is queued for the process.
    pub(super) fn send_signal(&self, pid: i64, signal: u64) -> i64 {
        if signal > 64 {
            return EINVAL;
        }
        let target = if pid <= 0 || pid as u32 == self.id {
            Some(self.own.clone())
        } else {
            self.shared.table.lock().iter().find(|(id, _)| *id == pid as u32).map(|(_, own)| own.clone())
        };
        match target {
            Some(own) if own.live.load(Ordering::Acquire) != 0 => {
                if signal != 0 {
                    own.pending.fetch_or(1 << (signal - 1), Ordering::AcqRel);
                }
                0
            }
            _ => ESRCH,
        }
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
        frame.rflags = words[17] & 0xCD5 | 0x202; // only the flags a program owns
        self.own.blocked.store(words[18] & !UNCATCHABLE, Ordering::Release);
        words[0..15][14] as i64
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
    if p.own.exiting.load(Ordering::Acquire) {
        p.thread_exit(false, 0); // another thread ended the program
        task::exit_user();
        return true;
    }
    deliver(p, frame)
}

/// Runs the first waiting signal: ignores it, ends the program, or sends the
/// thread into its handler (the context is kept on the user stack for sigreturn).
fn deliver(p: &mut Process, frame: &mut Frame) -> bool {
    loop {
        let ready = p.own.pending.load(Ordering::Acquire) & !p.own.blocked.load(Ordering::Acquire);
        if ready == 0 {
            return false;
        }
        let signal = ready.trailing_zeros() as u64 + 1;
        p.own.pending.fetch_and(!(1 << (signal - 1)), Ordering::AcqRel);
        let action = p.handlers[signal as usize];
        match action.handler {
            1 => continue,
            // SIGCHLD, SIGCONT, SIGURG, SIGWINCH are ignored by default
            0 if matches!(signal, 17 | 18 | 23 | 28) => continue,
            0 => {
                end(128 + signal as i32);
                return true;
            }
            handler => {
                // siginfo below the red zone, the context below that, then the return address: the restorer. The stack
                // pointer is the program's and may leave no room
                let room =
                    p.handler_stack(frame.rsp, action.flags).checked_sub(128 + 128).map(|a| a & !15).and_then(|info| {
                        let context = info.checked_sub(CONTEXT_WORDS * 8)? & !15;
                        Some((info, context, context.checked_sub(8)?))
                    });
                let Some((info, context, start)) =
                    room.filter(|&(info, _, start)| p.accessible(start, info + 128 - start, true))
                else {
                    end(139);
                    return true;
                };
                let mut words = [0u64; CONTEXT_WORDS as usize];
                words[..15].copy_from_slice(&frame.saved);
                (words[15], words[16], words[17]) = (frame.rip, frame.rsp, frame.rflags);
                words[18] = p.own.blocked.load(Ordering::Acquire);
                let mut siginfo = [0u64; 16];
                siginfo[0] = signal; // si_signo
                unsafe {
                    (start as *mut u64).write_unaligned(action.restorer);
                    (context as *mut [u64; CONTEXT_WORDS as usize]).write_unaligned(words);
                    (info as *mut [u64; 16]).write_unaligned(siginfo);
                }
                let mut blocked = p.own.blocked.load(Ordering::Acquire) | action.mask;
                if action.flags & SA_NODEFER == 0 {
                    blocked |= 1 << (signal - 1);
                }
                p.own.blocked.store(blocked & !UNCATCHABLE, Ordering::Release);
                if action.flags & SA_RESETHAND != 0 {
                    p.handlers[signal as usize] = SigAction::default();
                }
                frame.rip = handler;
                frame.rsp = start;
                (frame.saved[9], frame.saved[10], frame.saved[11]) = (signal, info, context); // rdi, rsi, rdx
                return false;
            }
        }
    }
}
