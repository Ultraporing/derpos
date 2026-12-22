//! DPMI: processor exceptions delivered to the program's own handlers (INT 31h 0202/0203).
//!
//! A fault of the program ends in the host's stub of its vector. If the program set a handler for it, the host builds
//! the DPMI 0.9 exception frame on the faulting stack and enters the handler through the stub's own `iret`. The
//! handler changes the frame (typically the address to continue at) and returns with a far return to a second stub,
//! where the host takes the values back, checks them against the program's descriptors and resumes. Frame, lowest
//! address first, words for 16 bit programs and dwords for 32 bit ones: return IP, return CS, error code, IP, CS,
//! flags, SP, SS. Nothing the handler writes is trusted: selectors must be the program's own code and stack
//! descriptors, and every stack access is checked against the descriptor's limit and the guest RAM.

use super::dpmi::{HOST_CODE, STUBS, cached};
use super::{Dos, Host};

/// The offset (in the host code segment) of the stub the handler returns to; its vector number is 256.
pub(super) const EXC_RET: usize = STUBS + 0x400;
/// The flags a resumed program may set itself (arithmetic, direction, trap, interrupt; not IOPL, NT, VM).
pub(super) const FLAGS_MASK: u32 = 0x0FD5;

/// A present, code segment descriptor (not a system one).
pub(super) fn is_code(d: u64) -> bool {
    d >> 47 & 1 != 0 && d >> 44 & 1 != 0 && d >> 43 & 1 != 0
}

/// A present, writable data segment descriptor.
fn is_stack(d: u64) -> bool {
    d >> 47 & 1 != 0 && d >> 44 & 1 != 0 && d >> 43 & 1 == 0 && d >> 41 & 1 != 0
}

impl<H: Host> Dos<H> {
    /// Calls the program's handler for exception `v`, if it set one. `false`: none, the caller ends the program.
    pub(super) fn exception_deliver(&mut self, v: usize, with_error: bool) -> bool {
        let Some(&(sel, off)) = self.dpmi.exceptions.get(v) else { return false };
        if sel == 0 || self.ldt_get(sel).is_none_or(|d| !is_code(d)) {
            return false;
        }
        let (ss, attr, _, _) = self.machine.descriptor(2);
        let sp = self.stack_pointer(attr);
        let first = with_error as usize;
        let error = if with_error { self.pushed(0) } else { Some(0) };
        let (Some(error), Some(eip), Some(cs), Some(flags)) =
            (error, self.pushed(first), self.pushed(first + 1), self.pushed(first + 2))
        else {
            return false;
        };
        let bit32 = self.dpmi.bit32;
        let size = self.word_size();
        let Some(old_sp) = sp.checked_add(((first + 3) * size) as u32).filter(|s| bit32 || *s <= 0xFFFF) else {
            return false;
        };
        let total = 11 * size;
        let Some(new_sp) = old_sp.checked_sub(total as u32) else { return false };
        // the entry (an iret frame for the stub) and below it the frame the handler sees
        let mut out = self.iret_frame(off, sel, flags & !0x300);
        for v in [EXC_RET as u32, HOST_CODE as u32, error, eip, cs, flags, old_sp, ss as u32] {
            out.extend_from_slice(&v.to_le_bytes()[..size]);
        }
        let Some(dst) = self.client(ss, new_sp, total) else { return false };
        dst.copy_from_slice(&out);
        self.machine.set_esp(new_sp);
        true
    }

    /// The handler returned: resume at the (possibly changed) frame.
    pub(super) fn exception_return(&mut self) {
        let (_, attr, _, base) = self.machine.descriptor(2);
        let sp = self.stack_pointer(attr);
        let size = if self.dpmi.bit32 { 4 } else { 2 };
        let at = (base as usize).wrapping_add(sp as usize);
        let Some(raw) = self.machine.memory.ram().get(at..at + 6 * size).map(|b| b.to_vec()) else {
            return self.fail_exit("DPMI: exception frame lost");
        };
        let field = |n: usize| (0..size).fold(0u32, |v, i| v | (raw[n * size + i] as u32) << (8 * i));
        let (eip, cs, flags, new_sp, new_ss) = (field(1), field(2) as u16, field(3), field(4), field(5) as u16);
        let (Some(cd), Some(sd)) = (self.ldt_get(cs), self.ldt_get(new_ss)) else {
            return self.fail_exit("DPMI: exception handler returned bad selectors");
        };
        if !is_code(cd) || !is_stack(sd) {
            return self.fail_exit("DPMI: exception handler returned bad selectors");
        }
        // the iret of the stub takes the program back; its frame goes on the program's stack
        let frame = self.iret_frame(eip, cs, flags & FLAGS_MASK | 2);
        let Some(low) = new_sp.checked_sub(frame.len() as u32) else { return self.fail_exit("DPMI: exception stack") };
        match self.client(new_ss, low, frame.len()) {
            Some(dst) => dst.copy_from_slice(&frame),
            None => return self.fail_exit("DPMI: exception stack"),
        }
        let (attributes, limit, base) = cached(sd);
        self.machine.set_descriptor(2, new_ss, attributes, limit, base);
        self.machine.set_esp(low);
    }

    /// The stack pointer as the program's stack segment sees it (16 bits unless the segment is a big one).
    pub(super) fn stack_pointer(&self, attributes: u16) -> u32 {
        let esp = self.machine.esp();
        if attributes >> 10 & 1 != 0 { esp } else { esp & 0xFFFF }
    }
}
