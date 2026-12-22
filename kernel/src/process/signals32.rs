//! Signals of 32 bit programs: the i386 calls and the two frames of Linux (`sigframe` and `rt_sigframe`). Everything
//! in a frame is the program's and may have been changed: `sigreturn` takes only the general registers, the user's
//! flags and FS and GS (through `tls::load`, which drops every selector but the program's own). CS, SS, DS and ES are
//! the kernel's choice, and of the FPU image only what `fxrstor` accepts.

use super::signals::{HANDLER_CLEARS, USER_FLAGS};
use super::*;
use crate::cpu::{USER_DATA, USER32_CODE};

const SA_SIGINFO: u64 = 4;
const SA_RESTORER: u64 = 0x0400_0000;
const SI_TKILL: i32 = -6;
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
const FXSAVE: usize = 512;

#[repr(C, align(16))]
struct Fxsave([u8; FXSAVE]);

fn save_vectors() -> Fxsave {
    let mut area = Fxsave([0; FXSAVE]);
    // SAFETY: a 16 byte aligned area of 512 bytes. The kernel uses no vector registers of its own, so these are the
    // thread's.
    unsafe { core::arch::asm!("fxsave64 [{}]", in(reg) &mut area) }
    area
}

/// Loads x87 and SSE registers from an image the program may have changed: reserved bits of MXCSR would fault.
fn load_vectors(mut area: Fxsave) {
    let allowed = match get32(&save_vectors().0, 28) {
        0 => 0xFFBF,
        mask => mask,
    };
    let mxcsr = get32(&area.0, 24) & allowed;
    put32(&mut area.0, 24, mxcsr);
    // SAFETY: aligned, and the only field that can raise an exception was sanitised
    unsafe { core::arch::asm!("fxrstor64 [{}]", in(reg) &area) }
}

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
    pub(super) fn enter_handler32(
        &mut self,
        frame: &mut Frame,
        signal: u64,
        action: SigAction,
        directed: bool,
    ) -> bool {
        if action.flags & SA_RESTORER == 0 {
            return false;
        }
        let info = action.flags & SA_SIGINFO != 0;
        let size = if info { RT_FRAME } else { FRAME };
        let top = self.handler_stack(frame.rsp, action.flags);
        let Some(fpu) = top.checked_sub(FXSAVE as u64).map(|a| a & !63) else { return false };
        // as Linux: the stack is 16 byte aligned where the handler's first argument lies
        let Some(start) = fpu.checked_sub(size as u64).and_then(|a| ((a + 4) & !15).checked_sub(4)) else {
            return false;
        };
        if !self.accessible(BASE + start, fpu + FXSAVE as u64 - start, true) {
            return false;
        }
        let blocked = task::blocked_signals();
        let [fs, gs] = crate::cpu::segments().map(u32::from);
        let mut context = [0u32; CONTEXT];
        (context[0], context[1], context[2], context[3]) = (gs, fs, USER_DATA as u32, USER_DATA as u32);
        for (word, register) in REGISTERS {
            context[word] = frame.saved[register] as u32;
        }
        (context[7], context[17]) = (frame.rsp as u32, frame.rsp as u32);
        (context[14], context[15], context[16]) = (frame.rip as u32, USER32_CODE as u32, frame.rflags as u32);
        (context[18], context[19], context[20]) = (USER_DATA as u32, fpu as u32, blocked as u32);
        let mut bytes = [0u8; RT_FRAME];
        put32(&mut bytes, 0, action.restorer as u32);
        put32(&mut bytes, 4, signal as u32);
        let (context_at, info_at, uc_at) = if info {
            let (info_at, uc_at) = (start + 16, start + RT_UCONTEXT as u64);
            put32(&mut bytes, 8, info_at as u32);
            put32(&mut bytes, 12, uc_at as u32);
            put32(&mut bytes, 16, signal as u32); // si_signo
            if directed {
                put32(&mut bytes, 24, SI_TKILL as u32); // si_code; si_pid behind it
                put32(&mut bytes, 28, self.id);
            }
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
        if self.put(BASE + fpu, &save_vectors().0) != 0 || self.put(BASE + start, &bytes[..size]) != 0 {
            return false;
        }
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
        if context[19] != 0 {
            let Some(area) = self.take::<FXSAVE>(BASE + context[19] as u64) else { return false };
            load_vectors(Fxsave(area));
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
    if !matches!(number, 29 | 67 | 119 | 126 | 173 | 174 | 175 | 176 | 186 | 238 | 270 | 284) {
        return None;
    }
    let process = current()?;
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    own.lock();
    let mut good = true;
    if matches!(number, 119 | 173) {
        good = process.sigreturn32(frame, number == 173);
    } else {
        let stack = frame.rsp;
        frame.saved[14] = process.signal_call32(number, a, stack) as u32 as u64;
    }
    own.unlock();
    cpu::cli();
    if !good {
        end(139);
        return Some(true);
    }
    Some(killed(frame))
}
