//! The signal frame of 64 bit programs, laid out as Linux's `rt_sigframe`: return address, `ucontext` (flags, link,
//! signal stack, `sigcontext`, mask) and `siginfo`, with the vector registers above. Everything in it is the
//! program's and may have been changed: `sigreturn` takes only the general registers, the user's flags and a
//! sanitised vector image.

use super::fsave;
use super::signals::{HANDLER_CLEARS, Info, USER_FLAGS};
use super::*;

/// Words of `struct sigcontext`: r8..r15, rdi, rsi, rbp, rbx, rdx, rax, rcx, rsp, rip, flags, segments, err,
/// trapno, oldmask, cr2, fpstate and 8 reserved.
const CONTEXT: usize = 32;
/// (word of the context, index in `Frame::saved`); words 15 to 17 are rsp, rip and flags.
const REGISTERS: [(usize, usize); 15] = [
    (0, 7),
    (1, 6),
    (2, 5),
    (3, 4),
    (4, 3),
    (5, 2),
    (6, 1),
    (7, 0),
    (8, 9),
    (9, 10),
    (10, 8),
    (11, 13),
    (12, 11),
    (13, 14),
    (14, 12),
];
/// `ucontext`: flags, link and the stack (pointer, flags, size) come before the context.
const UC_CONTEXT: usize = 40;
const UC_MASK: usize = UC_CONTEXT + CONTEXT * 8;
const UC: usize = UC_MASK + 8;
const SIGINFO: usize = 128;
/// Return address, ucontext, siginfo.
const FRAME: u64 = (8 + UC + SIGINFO) as u64;
const RED_ZONE: u64 = 128;

impl Process {
    /// Sends the thread into a 64 bit handler. The stack pointer is the program's and may leave no room (false).
    pub(super) fn enter_handler(&mut self, frame: &mut Frame, info: &Info, action: SigAction, mask: u64) -> bool {
        let Some(mut vectors) = task::vector_state() else { return false };
        vectors.save();
        let image = vectors.signal_image(task::permitted_state(), 0);
        let size = image.len() as u64;
        let mut top = self.handler_stack(frame.rsp, action.flags);
        if top == frame.rsp {
            let Some(below) = top.checked_sub(RED_ZONE) else { return false };
            top = below;
        }
        let Some(fpu) = top.checked_sub(size).map(|a| a & !63) else { return false };
        // as the ABI asks at a function's start: rsp + 8 is a multiple of 16
        let Some(start) = fpu.checked_sub(FRAME).and_then(|a| (a & !15).checked_sub(8)) else { return false };
        let mut context = [0u64; CONTEXT];
        for (word, register) in REGISTERS {
            context[word] = frame.saved[register];
        }
        (context[15], context[16], context[17]) = (frame.rsp, frame.rip, frame.rflags);
        context[18] = frame.cs | frame.ss() << 48;
        [context[19], context[20], context[22]] = [info.trap[1], info.trap[0], info.trap[2]];
        (context[21], context[23]) = (mask, fpu);
        let mut bytes = [0u8; FRAME as usize];
        bytes[..8].copy_from_slice(&action.restorer.to_le_bytes());
        let uc = &mut bytes[8..8 + UC];
        let (stack, flags, length) = match self.signal_stack {
            Some((sp, length)) => (sp, 0, length),
            None => (0, 2, 0), // SS_DISABLE
        };
        for (at, value) in [(16, stack), (24, flags), (32, length), (UC_MASK, mask)] {
            uc[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (i, word) in context.iter().enumerate() {
            uc[UC_CONTEXT + i * 8..][..8].copy_from_slice(&word.to_le_bytes());
        }
        bytes[8 + UC..].copy_from_slice(&info.bytes(true));
        if self.put(fpu, image) != 0 || self.put(start, &bytes) != 0 {
            return false;
        }
        crate::task::init_registers();
        frame.rip = action.handler;
        frame.rsp = start;
        frame.rflags &= !HANDLER_CLEARS;
        // signal, siginfo, ucontext, and no vector arguments
        (frame.saved[9], frame.saved[10], frame.saved[11]) = (info.signal, start + 8 + UC as u64, start + 8);
        frame.saved[14] = 0;
        true
    }

    /// rt_sigreturn: back to what the signal interrupted. Returns the old rax.
    pub(super) fn sigreturn(&mut self, frame: &mut Frame) -> i64 {
        // the handler's `ret` popped the return address
        let Some(bytes) = self.take::<UC>(frame.rsp) else {
            end(139);
            return 0;
        };
        let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let context: [u64; CONTEXT] = core::array::from_fn(|i| word(UC_CONTEXT + i * 8));
        if context[23] != 0 && !self.load_vectors(context[23]) {
            end(139);
            return 0;
        }
        for (at, register) in REGISTERS {
            frame.saved[register] = context[at];
        }
        (frame.rsp, frame.rip) = (context[15], context[16]);
        frame.rflags = context[17] & USER_FLAGS | 0x202;
        frame.vector = 0; // back with `iretq`: `sysretq` would lose rcx and r11 of an interrupted program
        task::set_blocked_signals(word(UC_MASK) & !UNCATCHABLE);
        context[13] as i64
    }

    /// The registers of a signal frame's image at `from`; false if it is not the program's memory.
    pub(super) fn load_vectors(&mut self, from: u64) -> bool {
        self.load_vectors_with(from, None)
    }

    /// The same for an i386 frame: the FSAVE header, which a handler may have changed, comes first and counts for
    /// the x87 registers, as on Linux.
    pub(super) fn load_vectors32(&mut self, from: u64) -> bool {
        let Some(legacy) = self.take::<{ fsave::SIZE }>(from) else { return false };
        self.load_vectors_with(from + fsave::SIZE as u64, Some(&legacy))
    }

    fn load_vectors_with(&mut self, from: u64, legacy: Option<&[u8; fsave::SIZE]>) -> bool {
        let Some(mut vectors) = task::vector_state() else { return false };
        let loaded = vectors.load_image(|offset, into| {
            let Some(at) = from.checked_add(offset) else { return false };
            let there = self.accessible(at, into.len() as u64, false);
            if there {
                usercopy::read_slice(at, into);
            }
            there
        });
        if loaded {
            if let Some(legacy) = legacy {
                fsave::into_fxsave(legacy, vectors.legacy_mut());
            }
            vectors.restore();
        }
        loaded
    }
}
