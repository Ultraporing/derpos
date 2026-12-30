//! DPMI: the switches between protected and real mode while a program runs, and the way back.
//!
//! Real mode code of the program (INT 31h 0300-0302, a real mode interrupt handler) and protected mode handlers that
//! are called from real mode (callbacks, hardware interrupts) run in the one guest CPU: the host saves what it
//! interrupts as a `Frame`, sets the CPU up for the other mode and goes on in the main loop. The called code returns to
//! a stub of the host (`REAL_RET`, `CALLBACK_RET`, `INTERRUPT_RET`), where the latest frame is taken back. The guest
//! can jump to a stub at any time: a return that does not fit the latest frame ends the program. The depth is
//! bounded; every level has a stack of its own in both modes.

use super::dpmi::{HOST_CODE, IRQ_BASE, REAL_RET, STUBS, cached, descriptor, selector};
use super::dpmi_exc::{FLAGS_MASK, is_code};
use super::{BIOS, Dos, HOST_STACKS, Host};
use crate::vm::Reg;

/// How deep the switches may nest.
pub(super) const FRAMES: usize = 8;
/// Where the program's protected mode handlers return to (offsets in the host code segment).
pub(super) const CALLBACK_RET: usize = STUBS + 257 * 4;
pub(super) const INTERRUPT_RET: usize = STUBS + 258 * 4;
/// The real mode stacks of the host: offset in the BIOS segment (behind the LDT), size of each level.
const REAL_STACKS: u16 = 0xC000;
const REAL_STACK: u16 = 0x400;
/// The size of a handler's stack in protected mode, for each level.
pub(super) const HANDLER_STACK: usize = 0x2000;
/// Carry, parity, adjust, zero, sign, overflow: what a software interrupt may answer with.
const ARITHMETIC: u16 = 0x8D5;
/// Interrupt and trap flag.
const IF_TF: u32 = 0x300;

/// The guest CPU without its floating point registers.
pub(super) struct State {
    /// ES, CS, SS, DS, FS, GS: selector, attributes, limit, base.
    segments: [(u16, u16, u32, u64); 6],
    /// EAX, EBX, ECX, EDX, ESI, EDI, EBP.
    general: [u32; 7],
    esp: u32,
    eip: u32,
    flags: u32,
    protected: bool,
}

pub(super) enum Frame {
    /// The program called real mode code; the results go into its call structure (selector, offset).
    /// `calls` names the passed up interrupt whose real mode vector the program calls this way.
    Call { program: State, structure: (u16, u32), calls: Option<usize> },
    /// An interrupt of protected mode is served by a real mode handler; a software interrupt returns its registers.
    Reflected { program: State, software: bool, vector: usize },
    /// A real mode callback runs: how it goes on is in the call structure the handler gives back.
    Callback,
    /// A hardware interrupt of real mode code is served by the protected mode handler; `eoi`: the host ends it.
    Interrupt { interrupted: State, eoi: Option<u8> },
    /// A software interrupt of real mode code that a protected mode handler serves.
    PassedUp { interrupted: State, vector: usize },
}

/// The real mode call structure of DPMI (50 bytes), as a copy.
#[derive(Clone)]
pub(super) struct CallRegs(pub [u8; 50]);

impl CallRegs {
    pub fn dword(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    pub fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    fn set_dword(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn set_word(&mut self, at: usize, value: u16) {
        self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
}

/// Where the segment registers are in the call structure: (offset, index of the register).
const SEGMENTS: [(usize, usize); 4] = [(34, 0), (36, 3), (38, 4), (40, 5)];

impl<H: Host> Dos<H> {
    /// Does the DPMI program itself run now (not real mode code, nor a real mode service for it)?
    pub(super) fn in_protected(&self) -> bool {
        self.dpmi.active && self.machine.protected() && !self.rm_call
    }

    /// The CPU goes to real mode: flat attributes in every segment (the caller sets their values).
    pub(super) fn to_real(&mut self) {
        let m = &mut self.machine;
        m.set_protected(false);
        for (i, access) in [0x93u16, 0x9B, 0x93, 0x93, 0x93, 0x93].into_iter().enumerate() {
            m.set_descriptor(i, 0, access, 0xFFFF, 0);
        }
        m.set_descriptor(6, 0, 0, 0xFFFF, 0);
        m.set_descriptor(8, 0, 0, 0x3FF, 0);
        self.timer.base = self.dpmi.real_base;
        self.unwatch();
    }

    /// The CPU goes to protected mode with the host's tables (the caller sets the segments).
    pub(super) fn to_protected(&mut self) {
        if !self.machine.protected() {
            self.dpmi.real_base = self.timer.base;
        }
        self.protected_tables();
        self.timer.base = IRQ_BASE;
        self.unwatch();
    }

    /// The next IRET belongs to other code: waiting ticks are delivered in the ordinary way again.
    fn unwatch(&mut self) {
        self.timer.watching = false;
        self.machine.watch_iret(false);
    }

    pub(super) fn state(&self) -> State {
        let m = &self.machine;
        State {
            segments: core::array::from_fn(|i| m.descriptor(i)),
            general: [m.eax(), m.ebx(), m.ecx(), m.edx(), m.esi(), m.edi(), m.ebp()],
            esp: m.esp(),
            eip: m.eip(),
            flags: m.eflags(),
            protected: m.protected(),
        }
    }

    pub(super) fn set_state(&mut self, s: &State) {
        if s.protected != self.machine.protected() {
            if s.protected { self.to_protected() } else { self.to_real() }
        }
        let m = &mut self.machine;
        for (i, d) in s.segments.iter().enumerate() {
            m.set_descriptor(i, d.0, d.1, d.2, d.3);
        }
        let [eax, ebx, ecx, edx, esi, edi, ebp] = s.general;
        self.set_general([eax, ebx, ecx, edx, esi, edi, ebp]);
        let m = &mut self.machine;
        m.set_esp(s.esp);
        m.set_eip(s.eip);
        m.set_eflags(s.flags);
    }

    /// EAX, EBX, ECX, EDX, ESI, EDI, EBP.
    fn set_general(&mut self, [eax, ebx, ecx, edx, esi, edi, ebp]: [u32; 7]) {
        let m = &mut self.machine;
        m.set_eax(eax);
        m.set_ebx(ebx);
        m.set_ecx(ecx);
        m.set_edx(edx);
        m.set_esi(esi);
        m.set_edi(edi);
        m.set_ebp(ebp);
    }

    /// The registers of a call structure, with its data segments as real mode ones.
    pub(super) fn load_call_regs(&mut self, r: &CallRegs) {
        self.set_general([28, 16, 24, 20, 4, 0, 8].map(|at| r.dword(at)));
        for (at, i) in SEGMENTS {
            self.real_segment(i, r.word(at));
        }
    }

    /// The registers as real mode code (or a service for it) left them, into a call structure.
    pub(super) fn store_call_regs(&mut self, r: &mut CallRegs, flags: u16) {
        let m = &self.machine;
        for (at, v) in
            [(0, m.edi()), (4, m.esi()), (8, m.ebp()), (16, m.ebx()), (20, m.edx()), (24, m.ecx()), (28, m.eax())]
        {
            r.set_dword(at, v);
        }
        r.set_word(32, flags);
        for (at, i) in SEGMENTS {
            r.set_word(at, m.descriptor(i).0);
        }
    }

    pub(super) fn real_segment(&mut self, index: usize, segment: u16) {
        self.machine.set_descriptor(
            index,
            segment,
            if index == 1 { 0x9B } else { 0x93 },
            0xFFFF,
            (segment as u64) << 4,
        );
    }

    /// Loads a segment register with a selector of the program, or the null selector if it is none.
    pub(super) fn load_selector(&mut self, index: usize, sel: u16) {
        let d = if sel == HOST_CODE { Some(Self::host_code(self.dpmi.bit32)) } else { self.ldt_get(sel) };
        match d.filter(|d| d >> 47 & 1 != 0) {
            Some(d) => {
                let (attributes, limit, base) = cached(d);
                self.machine.set_descriptor(index, sel, attributes, limit, base);
            }
            None => self.machine.set_descriptor(index, 0, 0, 0, 0),
        }
    }

    /// The top of the host's real mode stack for the next level.
    pub(super) fn real_stack(&self) -> (u16, u16) {
        (BIOS, REAL_STACKS + (self.dpmi.frames.len().min(FRAMES - 1) as u16 + 1) * REAL_STACK)
    }

    /// Leaves for real mode code at `target` (segment, offset) with `stack` (words, the lowest address last) on its
    /// stack at `ss:sp`. `false` (and nothing changed) if the frames or the stack have no room.
    pub(super) fn enter_real(
        &mut self,
        frame: Frame,
        target: (u16, u16),
        regs: Option<&CallRegs>,
        (ss, sp): (u16, u16),
        stack: &[u8],
        flags: u32,
    ) -> bool {
        // SP 0 is an empty stack of 64 KiB
        let top = if sp == 0 { 0x1_0000 } else { sp as usize };
        let Some(low) = top.checked_sub(stack.len()) else { return false };
        if self.dpmi.frames.len() >= FRAMES {
            return false;
        }
        match self.guest(ss, low as u16, stack.len()) {
            Some(room) => room.copy_from_slice(stack),
            None => return false,
        }
        self.dpmi.frames.push(frame);
        self.to_real();
        if let Some(r) = regs {
            self.load_call_regs(r);
        }
        self.real_segment(1, target.0);
        self.real_segment(2, ss);
        self.machine.set_esp(low as u32);
        self.machine.set_eip(target.1 as u32);
        self.machine.set_eflags(flags & FLAGS_MASK);
        true
    }

    /// The return address (and the flags, for code that ends with IRET) of real mode code the host calls.
    pub(super) fn real_return_frame(flags: Option<u16>) -> alloc::vec::Vec<u8> {
        let words = [Some(REAL_RET), Some(BIOS), flags];
        words.into_iter().flatten().flat_map(u16::to_le_bytes).collect()
    }

    /// Real mode code that the host called has returned: back to the program.
    pub(super) fn real_return(&mut self) {
        match self.dpmi.frames.pop() {
            Some(Frame::Call { program, structure: (sel, offset), .. }) => {
                let flags = self.machine.eflags() as u16;
                let Some(mut regs) = self.call_regs(sel, offset) else {
                    return self.fail_exit("DPMI: the real mode call structure is gone");
                };
                self.store_call_regs(&mut regs, flags);
                self.set_state(&program);
                if let Some(target) = self.selected(sel, offset, regs.0.len()) {
                    target.copy_from_slice(&regs.0);
                }
                self.carry(false);
            }
            Some(Frame::Reflected { program, software, .. }) => {
                let result = self.state();
                self.set_state(&program);
                if software {
                    self.set_general(result.general);
                    for bit in (0..12).map(|n| 1u16 << n).filter(|b| b & ARITHMETIC != 0) {
                        self.flag(bit, result.flags as u16 & bit != 0);
                    }
                }
            }
            _ => self.fail_exit("DPMI: a return from real mode without a call"),
        }
    }

    pub(super) fn call_regs(&mut self, sel: u16, offset: u32) -> Option<CallRegs> {
        let mut regs = CallRegs([0; 50]);
        regs.0.copy_from_slice(self.selected(sel, offset, 50)?);
        Some(regs)
    }

    /// Leaves real mode for the protected mode handler `target`, which returns with IRET to the host's stub `back`.
    /// It runs on the host's stack of this level, with interrupts off and no data segments. `false` (and nothing
    /// changed) if it cannot be called.
    fn enter_handler(&mut self, frame: Frame, target: (u16, u32), back: usize) -> bool {
        let level = self.dpmi.frames.len();
        let Some(code) = self.ldt_get(target.0).filter(|&d| is_code(d)) else { return false };
        if level >= FRAMES {
            return false;
        }
        self.dpmi.frames.push(frame);
        self.to_protected();
        let bit32 = self.dpmi.bit32;
        let stack = self.dpmi.reserved;
        self.ldt_set(stack, descriptor(HOST_STACKS as u32, 0xFFFF, 0x92, if bit32 { 4 } else { 0 }));
        self.load_selector(2, selector(stack));
        for i in [0, 3, 4, 5] {
            self.machine.set_descriptor(i, 0, 0, 0, 0);
        }
        let (attributes, limit, base) = cached(code);
        self.machine.set_descriptor(1, target.0, attributes, limit, base);
        let frame = self.iret_frame(back as u32, HOST_CODE, 2);
        let sp = (level + 1) * HANDLER_STACK - frame.len();
        self.machine.memory.ram()[HOST_STACKS + sp..HOST_STACKS + sp + frame.len()].copy_from_slice(&frame);
        self.machine.set_esp(sp as u32);
        self.machine.set_eip(target.1);
        self.machine.set_eflags(2);
        true
    }

    /// What an IRET of the program takes: address, code selector and flags, in its word size.
    pub(super) fn iret_frame(&self, offset: u32, sel: u16, flags: u32) -> alloc::vec::Vec<u8> {
        let size = self.word_size();
        [offset, sel as u32, flags].into_iter().flat_map(|v| v.to_le_bytes().into_iter().take(size)).collect()
    }

    /// Bytes of a stack entry of the gates: 4 for a 32 bit program, 2 for a 16 bit one.
    pub(super) fn word_size(&self) -> usize {
        if self.dpmi.bit32 { 4 } else { 2 }
    }

    /// The linear address of entry `n` of what a gate pushed on the program's stack.
    pub(super) fn pushed_at(&self, n: usize) -> usize {
        let (_, attributes, _, base) = self.machine.descriptor(2);
        (base as usize).wrapping_add(self.stack_pointer(attributes) as usize).wrapping_add(n * self.word_size())
    }

    pub(super) fn pushed(&mut self, n: usize) -> Option<u32> {
        let (at, size) = (self.pushed_at(n), self.word_size());
        let bytes = self.linear(at, size)?;
        Some(bytes.iter().rev().fold(0, |v, &b| v << 8 | b as u32))
    }

    /// Real mode code called callback `n` (the stub's VMMCALL): the program's handler gets the registers in its call
    /// structure at ES:(E)DI and the real mode stack at DS:(E)SI. A free callback does nothing (the stub's IRET).
    pub(super) fn callback_enter(&mut self, n: usize) {
        let Some((sel, offset, structure, at)) = self.dpmi.callbacks.get(n).copied().flatten() else { return };
        let level = self.dpmi.frames.len();
        let (ss, sp) = (self.reg(Reg::Ss), self.reg(Reg::Sp));
        let Some(mut regs) = self.call_regs(structure, at) else {
            return self.fail_exit("DPMI: the call structure of a callback is not there");
        };
        let flags = self.machine.eflags() as u16;
        self.store_call_regs(&mut regs, flags);
        regs.set_word(42, super::dpmi::CALLBACKS + n as u16 * 4);
        regs.set_word(44, BIOS);
        regs.set_word(46, sp);
        regs.set_word(48, ss);
        if !self.enter_handler(Frame::Callback, (sel, offset), CALLBACK_RET) {
            return self.fail_exit("DPMI: a callback cannot be called (handler or nesting)");
        }
        if let Some(target) = self.selected(structure, at, regs.0.len()) {
            target.copy_from_slice(&regs.0);
        }
        let caller = self.dpmi.reserved + 1 + level;
        self.ldt_set(caller, descriptor((ss as u32) << 4, 0xFFFF, 0x92, 0));
        self.load_selector(3, selector(caller));
        self.load_selector(0, structure);
        self.machine.set_esi(sp as u32);
        self.machine.set_edi(at);
    }

    /// The handler of a callback returned: real mode goes on as the call structure at ES:(E)DI says.
    pub(super) fn callback_return(&mut self) {
        let (es, edi) = (self.reg(Reg::Es), self.machine.edi());
        let edi = if self.dpmi.bit32 { edi } else { edi & 0xFFFF };
        let (Some(Frame::Callback), Some(r)) = (self.dpmi.frames.pop(), self.call_regs(es, edi)) else {
            return self.fail_exit("DPMI: a callback returned without its call structure");
        };
        self.to_real();
        self.load_call_regs(&r);
        self.real_segment(1, r.word(44));
        self.real_segment(2, r.word(48));
        self.machine.set_esp(r.word(46) as u32);
        self.machine.set_eip(r.word(42) as u32);
        self.machine.set_eflags(r.word(32) as u32 & FLAGS_MASK);
    }

    /// Calls the program's handler for a hardware interrupt that came while real mode code runs.
    pub(super) fn interrupt_enter(&mut self, target: (u16, u32), eoi: Option<u8>) -> bool {
        let interrupted = self.state();
        self.enter_handler(Frame::Interrupt { interrupted, eoi }, target, INTERRUPT_RET)
    }

    /// Calls the program's handler for a software interrupt of real mode code; `false` if there is no room for it.
    pub(super) fn software_enter(&mut self, target: (u16, u32), vector: usize) -> bool {
        let interrupted = self.state();
        self.enter_handler(Frame::PassedUp { interrupted, vector }, target, INTERRUPT_RET)
    }

    pub(super) fn interrupt_return(&mut self) {
        match self.dpmi.frames.pop() {
            Some(Frame::Interrupt { interrupted, eoi }) => {
                self.set_state(&interrupted);
                if let Some(line) = eoi {
                    self.pic_eoi(Some(line));
                }
            }
            Some(Frame::PassedUp { interrupted, .. }) => {
                let result = self.state();
                self.set_state(&interrupted);
                self.set_general(result.general);
            }
            _ => self.fail_exit("DPMI: a return from an interrupt that was none"),
        }
    }

    /// Runs the real mode handler of `vector` for an interrupt that came in protected mode.
    pub(super) fn reflect(&mut self, vector: usize, software: bool) -> bool {
        let (ip, cs) = self.vector(vector);
        let program = self.state();
        let stack = Self::real_return_frame(Some(2));
        self.enter_real(Frame::Reflected { program, software, vector }, (cs, ip), None, self.real_stack(), &stack, 0)
    }

    /// The flags real mode code of a call starts with: those of the structure, interrupts and tracing off for handlers.
    pub(super) fn call_flags(flags: u16, handler: bool) -> u32 {
        flags as u32 & !if handler { IF_TF } else { 0x100 }
    }
}
