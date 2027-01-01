//! Signals that the kernel raises itself (CPU faults and SIGCHLD), `rt_sigsuspend` and which system calls a signal
//! with `SA_RESTART` starts again.

use super::signals::{Info, SI_KERNEL};
use super::*;

const SIGILL: u64 = 4;
const SIGTRAP: u64 = 5;
const SIGBUS: u64 = 7;
const SIGFPE: u64 = 8;
const SIGSEGV: u64 = 11;
pub(super) const SIGCHLD: u64 = 17;

/// The signal of a CPU exception in user mode and its `si_code`, as Linux gives them.
pub(super) fn signal_of(vector: u64, error: u64) -> (u64, i32) {
    match vector {
        0 => (SIGFPE, 1),  // FPE_INTDIV
        1 => (SIGTRAP, 2), // TRAP_TRACE
        3 => (SIGTRAP, SI_KERNEL),
        6 => (SIGILL, 2), // ILL_ILLOPN
        7 => (SIGILL, 1), // a first use of optional state without permission (XFD), as Linux
        11 | 12 => (SIGBUS, SI_KERNEL),
        14 if error & super::revoke::NO_PAGE != 0 => (SIGBUS, 2), // BUS_ADRERR: a driver had no page
        14 if error & 32 != 0 => (SIGSEGV, 4),                    // SEGV_PKUERR
        14 => (SIGSEGV, if error & 1 == 0 { 1 } else { 2 }),      // SEGV_MAPERR, SEGV_ACCERR
        16 | 19 => (SIGFPE, float_code(vector)),
        17 => (SIGBUS, 1), // BUS_ADRALN
        _ => (SIGSEGV, SI_KERNEL),
    }
}

/// Which floating point exception the unmasked flags of x87 or SSE show.
fn float_code(vector: u64) -> i32 {
    let flags: u32 = if vector == 19 {
        let mut mxcsr: u32 = 0;
        // SAFETY: stores the thread's control register
        unsafe { core::arch::asm!("stmxcsr [{}]", in(reg) &mut mxcsr) }
        mxcsr & !(mxcsr >> 7)
    } else {
        let status: u16;
        let mut control: u16 = 0;
        // SAFETY: reads the thread's x87 status word and stores its control word
        unsafe {
            core::arch::asm!("fnstsw ax", out("ax") status);
            core::arch::asm!("fnstcw [{}]", in(reg) &mut control);
        }
        (status & !control) as u32
    };
    match flags & 0x3F {
        f if f & 1 != 0 => 7,  // FPE_FLTINV
        f if f & 4 != 0 => 3,  // FPE_FLTDIV
        f if f & 8 != 0 => 4,  // FPE_FLTOVF
        f if f & 16 != 0 => 5, // FPE_FLTUND
        _ => 6,                // FPE_FLTRES
    }
}

/// The exit code of a program that a CPU exception ended, as if the signal had killed it.
pub(super) fn exit_code_of(vector: u64, error: u64) -> i32 {
    128 + signal_of(vector, error).0 as i32
}

impl Process {
    /// Is `number` a call that receives from `descriptor`, and has that socket SO_RCVTIMEO set? It does not start
    /// again then.
    pub(super) fn has_receive_timeout(&mut self, number: u64, descriptor: u64) -> bool {
        matches!(number, 0 | 19 | 43 | 45 | 47 | 288) && self.receive_timeout(descriptor) != 0
    }

    /// Sends a faulting thread into its handler. False: there is none, or the signal is blocked or ignored (then it
    /// ends the program, as on Linux, since the instruction would fault again).
    pub(super) fn fault_signal(&mut self, frame: &mut Frame, address: u64) -> bool {
        let (vector, error) = (frame.vector, frame.error);
        let (signal, code) = signal_of(vector, error);
        let action = self.handlers[signal as usize];
        let blocked = task::blocked_signals();
        if action.handler <= 1 || blocked >> (signal - 1) & 1 != 0 {
            return false;
        }
        // only a page fault has an address that belongs to it; the others name the instruction
        let (at, cr2) = match vector {
            14 => (address, address),
            0 | 6 | 7 | 16 | 19 => (frame.rip, 0),
            _ => (0, 0),
        };
        let info =
            Info { signal, code, pid: 0, status: 0, address: at, fault: true, trap: [vector, error, cr2], perf: None };
        // the return path takes the error word for the pointer to a flag after a thread switch: 0 means none
        frame.error = 0;
        self.raise(frame, &info, action, blocked)
    }

    /// rt_sigsuspend: waits with another mask until a handler has to run. The mask that comes back after it is the
    /// second value; `deliver` restores it.
    pub(super) fn suspend(&mut self, mask: u64) -> (i64, u64) {
        let old = task::blocked_signals();
        task::set_blocked_signals(mask & !UNCATCHABLE);
        while !self.interrupted() {
            self.sleep_unlocked(key(&self.own.pending));
        }
        (EINTR, old)
    }

    /// The signals a waiting call has to give up for: not the ignored ones.
    pub(super) fn waking_signals(&self) -> u64 {
        let mut ready = self.ready_signals();
        // as on Linux a traced thread stops for every signal, also one that would be ignored
        if ready != 0 && super::trace::mine(self).is_some() {
            return ready;
        }
        let mut waking = 0;
        while ready != 0 {
            let signal = ready.trailing_zeros() as u64 + 1;
            let bit = 1 << (signal - 1);
            ready &= !bit;
            let handler = self.handlers[signal as usize].handler;
            if handler > 1 || handler == 0 && !ignored_by_default(signal) {
                waking |= bit;
            }
        }
        waking
    }

    /// Tells the parent that this process has ended (`thread_exit` of its last thread).
    pub(super) fn tell_parent(&self) {
        if let Some(parent) = self.own.parent.upgrade() {
            let code = self.own.exit_code.load(Ordering::Acquire) as u32;
            parent.child_gone.store((self.id as u64) << 32 | code as u64, Ordering::Release);
            parent.pending.fetch_or(1 << (SIGCHLD - 1), Ordering::AcqRel);
        }
    }
}

/// SIGCHLD, SIGCONT, SIGURG, SIGWINCH.
pub(super) fn ignored_by_default(signal: u64) -> bool {
    matches!(signal, 17 | 18 | 23 | 28)
}

/// The waits with a time or a mask of their own, which start again only where no handler runs: poll, select, pause,
/// nanosleep, rt_sigsuspend, a futex wait, clock_nanosleep, pselect6, ppoll.
pub(super) fn restarts_unhandled(number: u64) -> bool {
    matches!(number, 7 | 23 | 34 | 35 | 130 | 202 | 230 | 270 | 271)
}

/// The same calls of a 32 bit program.
pub(super) fn restarts_unhandled32(number: u32) -> bool {
    matches!(number, 29 | 72 | 142 | 162 | 168 | 179 | 240 | 267 | 308 | 309 | 407 | 413 | 414 | 422)
}

/// The 64 bit calls that start again after a handler with `SA_RESTART`: read, write, ioctl, readv, writev, wait4,
/// waitid, accept, recvfrom, recvmsg and a futex wait without a timeout. Calls with a timeout or a mask of their own
/// never do (for a socket with SO_RCVTIMEO: `has_receive_timeout`).
pub(super) fn restartable(number: u64, timeout: u64) -> bool {
    matches!(number, 0 | 1 | 16 | 19 | 20 | 43 | 45 | 47 | 61 | 247 | 288) || number == 202 && timeout == 0
}

/// The same by i386 numbers.
pub(super) fn restartable32(number: u32, timeout: u64) -> bool {
    matches!(number, 3 | 4 | 7 | 54 | 114 | 145 | 146 | 284) || number == 240 && timeout == 0
}
