//! Signals of 32 bit programs: the i386 calls and the two frames of Linux (`sigframe` and `rt_sigframe`). Everything
//! in a frame is the program's and may have been changed: `sigreturn` takes only the general registers, the user's
//! flags and FS and GS (through `tls::load`, which drops every selector but the program's own). CS, SS, DS and ES are
//! the kernel's choice, and of the FPU image only what `fxrstor` accepts.

use super::fsave;
use super::sigfault::restartable32;
use super::sigfault::restarts_unhandled32;
use super::signals::{After, HANDLER_CLEARS, Info, USER_FLAGS, killed_for};
use super::*;
use crate::cpu::{USER_DATA, USER32_CODE};

const SA_SIGINFO: u64 = 4;
const SA_RESTORER: u64 = 0x0400_0000;
/// `struct sigcontext` of i386 in words: gs, fs, es, ds, di, si, bp, sp, bx, dx, cx, ax, trapno, err, ip, cs, flags,
/// sp at the signal, ss, fpstate, oldmask, cr2.
const CONTEXT: usize = 22;
const CONTEXT_BYTES: usize = CONTEXT * 4;
/// The general registers of the context (word, index in `Frame::saved`); word 7 is the stack pointer.
const REGISTERS: [(usize, usize); 7] = [(4, 9), (5, 10), (6, 8), (8, 13), (9, 11), (10, 12), (11, 14)];
/// Return address, signal, context, the upper half of the old mask.
const FRAME: usize = 8 + CONTEXT_BYTES + 4;
/// Return address, signal, two pointers, siginfo, ucontext (flags, link, stack, context, mask).
const RT_FRAME: usize = 16 + 128 + 20 + CONTEXT_BYTES + 8;
const RT_UCONTEXT: usize = 16 + 128;

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn words<const N: usize>(values: [u64; 5]) -> [u8; N] {
    let mut bytes = [0u8; N];
    for (i, value) in values.into_iter().take(N / 4).enumerate() {
        put32(&mut bytes, i * 4, value as u32);
    }
    bytes
}

impl Process {
    /// Sends a 32 bit thread into its handler. False if the program's stack has no room or there is no restorer
    /// (there is no vDSO to return through).
    pub(super) fn enter_handler32(&mut self, frame: &mut Frame, info: &Info, action: SigAction, blocked: u64) -> bool {
        if action.flags & SA_RESTORER == 0 {
            return false;
        }
        let signal = info.signal;
        let wants_info = action.flags & SA_SIGINFO != 0;
        let size = if wants_info { RT_FRAME } else { FRAME };
        let top = self.handler_stack(frame.rsp, action.flags);
        let Some(mut vectors) = task::vector_state() else { return false };
        vectors.save();
        let image = vectors.signal_image(task::permitted_state(), fsave::SIZE);
        // as Linux: the FSAVE form of the x87 registers, then the FXSAVE or XSAVE image on a 64 byte boundary
        let legacy = fsave::from_fxsave(image);
        let area = (fsave::SIZE + image.len()) as u64;
        let below = top.checked_sub(image.len() as u64).map(|a| a & !63);
        let Some(fpu) = below.and_then(|a| a.checked_sub(fsave::SIZE as u64)) else { return false };
        // as Linux: the stack is 16 byte aligned where the handler's first argument lies
        let Some(start) = fpu.checked_sub(size as u64).and_then(|a| ((a + 4) & !15).checked_sub(4)) else {
            return false;
        };
        if !self.accessible(BASE + start, fpu + area - start, true) {
            return false;
        }
        let [fs, gs] = crate::cpu::segments().map(u32::from);
        let mut context = [0u32; CONTEXT];
        (context[0], context[1], context[2], context[3]) = (gs, fs, USER_DATA as u32, USER_DATA as u32);
        for (word, register) in REGISTERS {
            context[word] = frame.saved[register] as u32;
        }
        (context[7], context[17]) = (frame.rsp as u32, frame.rsp as u32);
        (context[14], context[15], context[16]) = (frame.rip as u32, USER32_CODE as u32, frame.rflags as u32);
        (context[18], context[19], context[20]) = (USER_DATA as u32, fpu as u32, blocked as u32);
        let [vector, error, cr2] = info.trap.map(|v| v as u32);
        (context[12], context[13], context[21]) = (vector, error, cr2);
        let mut bytes = [0u8; RT_FRAME];
        put32(&mut bytes, 0, action.restorer as u32);
        put32(&mut bytes, 4, signal as u32);
        let (context_at, info_at, uc_at) = if wants_info {
            let (info_at, uc_at) = (start + 16, start + RT_UCONTEXT as u64);
            put32(&mut bytes, 8, info_at as u32);
            put32(&mut bytes, 12, uc_at as u32);
            bytes[16..16 + 128].copy_from_slice(&info.bytes(false));
            // uc_stack: the signal stack
            match self.signal_stack {
                Some((sp, length)) => {
                    put32(&mut bytes, RT_UCONTEXT + 8, sp as u32);
                    put32(&mut bytes, RT_UCONTEXT + 16, length as u32);
                }
                None => put32(&mut bytes, RT_UCONTEXT + 12, 2), // SS_DISABLE
            }
            let at = RT_UCONTEXT + 20;
            put32(&mut bytes, at + CONTEXT_BYTES, blocked as u32);
            put32(&mut bytes, at + CONTEXT_BYTES + 4, (blocked >> 32) as u32);
            (at, info_at, uc_at)
        } else {
            put32(&mut bytes, 8 + CONTEXT_BYTES, (blocked >> 32) as u32);
            (8, 0, 0)
        };
        for (i, word) in context.iter().enumerate() {
            put32(&mut bytes, context_at + i * 4, *word);
        }
        if self.put(BASE + fpu, &legacy) != 0
            || self.put(BASE + fpu + fsave::SIZE as u64, image) != 0
            || self.put(BASE + start, &bytes[..size]) != 0
        {
            return false;
        }
        crate::task::init_registers();
        frame.rip = action.handler;
        frame.rsp = start;
        frame.rflags &= !HANDLER_CLEARS;
        // the arguments also in eax, edx and ecx, as Linux passes them
        (frame.saved[14], frame.saved[11], frame.saved[12]) = (signal, info_at, uc_at);
        true
    }

    /// sigreturn and rt_sigreturn. False if the frame cannot be read: that ends the program, as on Linux.
    fn sigreturn32(&mut self, frame: &mut Frame, rt: bool) -> bool {
        // the handler's `ret` popped the return address, and the restorer of the old form popped the signal too
        let stack = frame.rsp;
        let context_at = if rt { stack + RT_UCONTEXT as u64 - 4 + 20 } else { stack };
        let Some(bytes) = self.take::<CONTEXT_BYTES>(BASE + context_at) else { return false };
        let context: [u32; CONTEXT] = core::array::from_fn(|i| get32(&bytes, i * 4));
        // the upper half of the mask (rt: all of it) lies behind the context
        let behind = BASE + context_at + CONTEXT_BYTES as u64;
        let mask = if rt {
            self.take::<8>(behind).map(u64::from_le_bytes)
        } else {
            self.take::<4>(behind).map(|high| (u32::from_le_bytes(high) as u64) << 32 | context[20] as u64)
        };
        let Some(mask) = mask else { return false };
        if context[19] != 0 && !self.load_vectors32(BASE + context[19] as u64) {
            return false;
        }
        for (word, register) in REGISTERS {
            frame.saved[register] = context[word] as u64;
        }
        (frame.rsp, frame.rip) = (context[7] as u64, context[14] as u64);
        frame.rflags = context[16] as u64 & USER_FLAGS | 0x202;
        task::set_selectors([context[1] as u16, context[0] as u16]);
        task::set_blocked_signals(mask & !UNCATCHABLE);
        true
    }

    /// rt_sigaction: handler, flags, restorer, 8 bytes of mask.
    fn rt_sigaction32(&mut self, signal: u64, new: u64, old: u64, size: u64) -> i64 {
        if size != 8 {
            return EINVAL;
        }
        let read = |b: [u8; 20]| SigAction {
            handler: get32(&b, 0) as u64,
            flags: get32(&b, 4) as u64,
            restorer: get32(&b, 8) as u64,
            mask: (get32(&b, 16) as u64) << 32 | get32(&b, 12) as u64,
        };
        self.action32(signal, new, old, read, |a| words([a.handler, a.flags, a.restorer, a.mask, a.mask >> 32]))
    }

    /// The old sigaction: handler, mask, flags, restorer.
    fn old_sigaction32(&mut self, signal: u64, new: u64, old: u64) -> i64 {
        let read = |b: [u8; 16]| SigAction {
            handler: get32(&b, 0) as u64,
            mask: get32(&b, 4) as u64,
            flags: get32(&b, 8) as u64,
            restorer: get32(&b, 12) as u64,
        };
        self.action32(signal, new, old, read, |a| words([a.handler, a.mask, a.flags, a.restorer, 0]))
    }

    fn action32<const N: usize>(
        &mut self,
        signal: u64,
        new: u64,
        old: u64,
        read: impl FnOnce([u8; N]) -> SigAction,
        write: impl FnOnce(SigAction) -> [u8; N],
    ) -> i64 {
        if !(1..=64).contains(&signal) || (new != 0 && UNCATCHABLE >> (signal - 1) & 1 != 0) {
            return EINVAL;
        }
        let action = if new == 0 {
            None
        } else {
            let Some(bytes) = self.take::<N>(BASE + new) else { return EFAULT };
            Some(read(bytes))
        };
        if old != 0 && self.put(BASE + old, &write(self.handlers[signal as usize])) != 0 {
            return EFAULT;
        }
        if let Some(action) = action {
            self.handlers[signal as usize] = action;
            self.note_child_stops(signal);
        }
        0
    }

    /// The old sigprocmask with a 32 bit mask.
    fn old_sigprocmask32(&mut self, how: u64, set: u64, old: u64) -> i64 {
        let blocked = task::blocked_signals();
        let set = if set == 0 {
            None
        } else {
            let Some(bytes) = self.take::<4>(BASE + set) else { return EFAULT };
            Some(u32::from_le_bytes(bytes) as u64)
        };
        if old != 0 && self.put(BASE + old, &(blocked as u32).to_le_bytes()) != 0 {
            return EFAULT;
        }
        if let Some(set) = set {
            let new = match how {
                0 => blocked | set,
                1 => blocked & !set,
                2 => blocked & !0xFFFF_FFFF | set,
                _ => return EINVAL,
            };
            task::set_blocked_signals(new & !UNCATCHABLE);
        }
        0
    }

    /// The i386 signal and wait calls; `a` holds the arguments as the program gave them, `stack` is its stack pointer.
    fn signal_call32(&mut self, number: u32, a: [u64; 6], stack: u64) -> i64 {
        let at = |value: u64| if value == 0 { 0 } else { BASE + value };
        let signed = |value: u64| value as u32 as i32 as i64;
        match number {
            // pause: until a signal comes
            29 => {
                while !self.interrupted() {
                    self.sleep_unlocked(key(&self.own.pending));
                }
                EINTR
            }
            67 => self.old_sigaction32(a[0], a[1], a[2]),
            126 => self.old_sigprocmask32(a[0], a[1], a[2]),
            174 => self.rt_sigaction32(a[0], a[1], a[2], a[3]),
            175 if a[3] == 8 => self.sigprocmask(a[0], at(a[1]), at(a[2])),
            176 if a[1] == 8 => {
                let directed = self.own.targets.of(task::current_tid());
                let pending = (self.own.pending.load(Ordering::Acquire) | directed) & task::blocked_signals();
                self.put(at(a[0]), &pending.to_le_bytes())
            }
            175 | 176 => EINVAL,
            186 => self.sigaltstack32(a[0], a[1], stack),
            238 => self.send_thread_signal(None, signed(a[0]), a[1]),
            270 => self.send_thread_signal(Some(signed(a[0])), signed(a[1]), a[2]),
            284 => self.waitid(signed(a[0]), signed(a[1]), at(a[2]), a[3], at(a[4]), true),
            _ => ENOSYS,
        }
    }

    /// sigsuspend (mask in edx, 32 signals) and rt_sigsuspend (pointer to 64). The result and the mask to restore.
    fn suspend32(&mut self, number: u32, a: [u64; 6]) -> Option<(i64, Option<u64>)> {
        let mask = match number {
            72 => a[2],
            179 if a[1] == 8 => match self.take::<8>(BASE + a[0]) {
                Some(bytes) => u64::from_le_bytes(bytes),
                None => return Some((EFAULT, None)),
            },
            179 => return Some((EINVAL, None)),
            _ => return None,
        };
        let (result, old) = self.suspend(mask);
        Some((result, Some(old)))
    }

    /// sigaltstack with the `stack_t` of i386: pointer, flags, size.
    fn sigaltstack32(&mut self, new: u64, old: u64, stack: u64) -> i64 {
        let request = if new == 0 {
            None
        } else {
            let Some(b) = self.take::<12>(BASE + new) else { return EFAULT };
            Some((get32(&b, 0) as u64, get32(&b, 4), get32(&b, 8) as u64))
        };
        let (change, (sp, flags, size)) = match self.signal_stack_change(request, stack) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if old != 0 && self.put(BASE + old, &words::<12>([sp, flags as u64, size, 0, 0])) != 0 {
            return EFAULT;
        }
        if let Some(change) = change {
            self.signal_stack = change;
        }
        0
    }
}

/// Handles the i386 `number` if it is a signal call or waitid. `Some(true)` if the thread has ended. Interrupts are off
/// on entry and on return.
pub(super) fn handle(frame: &mut Frame, number: u32, a: [u64; 6]) -> Option<bool> {
    if !matches!(number, 29 | 67 | 72 | 119 | 126 | 173 | 174 | 175 | 176 | 179 | 186 | 238 | 270 | 284) {
        return None;
    }
    let process = current()?;
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    own.lock();
    let mut good = true;
    let mut after = After::default();
    if matches!(number, 119 | 173) {
        good = process.sigreturn32(frame, number == 173);
    } else if let Some((result, old)) = process.suspend32(number, a) {
        after.restore = old;
        after.quiet = (result == EINTR).then_some(number as u64);
        frame.saved[14] = result as u32 as u64;
    } else {
        let stack = frame.rsp;
        let result = process.signal_call32(number, a, stack);
        if result == EINTR && restartable32(number, 0) {
            after.restart = Some(number as u64);
        } else if result == EINTR && restarts_unhandled32(number) {
            after.quiet = Some(number as u64);
        }
        frame.saved[14] = result as u32 as u64;
    }
    own.unlock();
    cpu::cli();
    if !good {
        end(139);
        return Some(true);
    }
    Some(killed_for(current(), frame, after))
}
