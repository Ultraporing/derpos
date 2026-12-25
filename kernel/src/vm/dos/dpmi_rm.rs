//! DPMI: calls into the real mode side (INT 31h 0300-0302) and DOS memory (0100-0102).
//!
//! The DOS services are the host's own code, so a call of a real mode interrupt vector that still points to the
//! host's BIOS stubs runs the service at once, with the registers of the call structure and real mode segments (the
//! program's descriptors are put back afterwards). Real mode code of the program itself runs in the guest after a
//! switch to real mode (dpmi_frames.rs).

use super::dpmi::{descriptor, selector};
use super::dpmi_frames::{CallRegs, Frame};
use super::{BIOS, Dos, Host};
use crate::vm::Reg;

const NO_MEMORY: u16 = 0x8012;
const INVALID_SELECTOR: u16 = 0x8022;
const INVALID_VALUE: u16 = 0x8021;
const NO_STACK: u16 = 0x8012;
/// What parameters and return address may take of a stack the host provides (the rest is the procedure's).
const HOST_STACK_ROOM: usize = 0x200;

/// What INT 31h 0300, 0301 and 0302 call.
pub(super) enum RealCall {
    Interrupt(u8),
    Far,
    Iret,
}

impl<H: Host> Dos<H> {
    /// 0100: a block of DOS memory, `bx` paragraphs: segment in AX, selector in DX.
    pub(super) fn dos_memory_alloc(&mut self, paragraphs: u16) {
        let gaps = self.gaps();
        let found = gaps.iter().find(|g| g.1 >= paragraphs).copied();
        match (found, self.ldt_alloc()) {
            (Some((start, _)), Some(index)) if paragraphs > 0 => {
                self.blocks.push((start, paragraphs));
                let limit = (paragraphs as u32 * 16).saturating_sub(1).min(0xFFFF);
                self.ldt_set(index, descriptor((start as u32) << 4, limit, 0x92, 0));
                self.put(Reg::Ax, start);
                self.put(Reg::Dx, selector(index));
                self.carry(false);
            }
            (found, index) => {
                if let Some(i) = index {
                    self.ldt_set(i, 0);
                }
                let largest = found.map_or_else(|| gaps.iter().map(|g| g.1).max().unwrap_or(0), |g| g.1);
                self.put(Reg::Ax, NO_MEMORY);
                self.put(Reg::Bx, largest);
                self.carry(true);
            }
        }
    }

    /// 0101: gives the block of selector DX back.
    pub(super) fn dos_memory_free(&mut self, sel: u16) {
        let Some(d) = self.ldt_get(sel) else {
            self.put(Reg::Ax, INVALID_SELECTOR);
            return self.carry(true);
        };
        let segment = ((d >> 16 & 0xFF_FFFF) >> 4) as u16;
        match self.blocks.iter().position(|b| b.0 == segment) {
            Some(at) => {
                self.blocks.remove(at);
                self.ldt_set((sel >> 3) as usize, 0);
            }
            None => {
                self.put(Reg::Ax, INVALID_SELECTOR);
                self.carry(true);
            }
        }
    }

    /// 0300, 0301, 0302: runs real mode code with the registers of the call structure at `sel:offset`: the interrupt
    /// `vector`, or the procedure at the structure's CS:IP (one that ends with a far return, or with IRET).
    pub(super) fn real_call(&mut self, kind: RealCall, sel: u16, offset: u32) {
        let Some(regs) = self.call_regs(sel, offset) else {
            return self.fail31(INVALID_VALUE);
        };
        let target = match kind {
            RealCall::Interrupt(vector) => {
                let (ip, cs) = self.vector(vector as usize);
                // EXEC needs a real mode CPU to load the child into, the end of a program one to go on with its parent
                let switches = match vector {
                    0x20 | 0x27 => true,
                    0x21 => matches!(regs.word(28) >> 8, 0x00 | 0x4B | 0x4C),
                    _ => false,
                };
                if cs == BIOS && ip == vector as u16 * 4 && !switches {
                    return self.serve_real(vector, regs, sel, offset);
                }
                (cs, ip)
            }
            _ => (regs.word(44), regs.word(42)),
        };
        let handler = !matches!(kind, RealCall::Far);
        let flags = regs.word(32);
        let mut stack = Self::real_return_frame(handler.then_some(flags));
        // CX words from the program's stack (above what the gate of INT 31h pushed) are the parameters
        let words = self.reg(Reg::Cx) as usize * 2;
        if words > 0 {
            let (ss, attributes, _, _) = self.machine.descriptor(2);
            let from = self.stack_pointer(attributes).checked_add(3 * self.word_size() as u32);
            let Some(parameters) = from.and_then(|sp| self.client(ss, sp, words)) else {
                return self.fail31(INVALID_VALUE);
            };
            stack.extend_from_slice(parameters);
        }
        let own = (regs.word(48), regs.word(46));
        let at = if own == (0, 0) { self.real_stack() } else { own };
        if own == (0, 0) && stack.len() > HOST_STACK_ROOM {
            return self.fail31(NO_STACK);
        }
        let program = self.state();
        let simulated = match kind {
            RealCall::Interrupt(vector) => Some(vector as usize),
            _ => None,
        };
        let calls = self.passed_up_call(simulated, target);
        let frame = Frame::Call { program, structure: (sel, offset), calls };
        if !self.enter_real(frame, target, Some(&regs), at, &stack, Self::call_flags(flags, handler)) {
            self.fail31(NO_STACK);
        }
    }

    /// A service of the host's own BIOS and DOS, called with real mode registers: runs at once.
    fn serve_real(&mut self, vector: u8, mut regs: CallRegs, sel: u16, offset: u32) {
        let program = self.state();
        self.load_call_regs(&regs);
        self.rm_flags = Some(regs.word(32));
        self.rm_call = true;
        self.service(vector);
        self.rm_call = false;
        let flags = self.rm_flags.take().unwrap_or(0);
        self.store_call_regs(&mut regs, flags);
        self.set_state(&program);
        if let Some(target) = self.client(sel, offset, regs.0.len()) {
            target.copy_from_slice(&regs.0);
        }
        self.carry(false);
    }
}
