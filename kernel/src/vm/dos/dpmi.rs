//! A DPMI 0.9 host for protected mode programs (DJGPP, Watcom with DOS/32 or PMODE/W in DPMI mode).
//!
//! The program finds the host with INT 2Fh AX=1687h and calls its switch entry; the host then puts the guest CPU
//! into protected mode (at privilege level 0: the nested page tables, not the guest's rings, contain it). The host
//! owns the GDT, the IDT and the LDT, which live in the BIOS segment of the guest; every IDT gate leads to a stub
//! `vmmcall; iretd` (`vmcall` on Intel), so software interrupts and exceptions end up in the host (`pm_call`). The program's own selectors
//! are LDT entries the host hands out (INT 31h) and checks again on every access (`client`).

use super::dpmi_frames::{FRAMES, Frame};
use super::{BIOS, Dos, Host};
use crate::vm::Reg;
use alloc::vec::Vec;

/// Linear address of the host's tables and stubs (the upper half of the BIOS segment).
pub(super) const HOST: usize = 0xF_8000;
const GDT: usize = HOST;
const IDT: usize = HOST + 0x100;
pub(super) const STUBS: usize = 0x1000; // offset in the host code segment
const LDT: usize = HOST + 0x2000;
pub(super) const LDT_ENTRIES: usize = 1024;
/// The real mode address of the switch entry (a `vmmcall`).
pub(super) const SWITCH: u16 = 0x900;
/// The real mode addresses given out as callbacks (16 stubs `vmmcall; iret`).
pub(super) const CALLBACKS: u16 = 0xA00;
/// Where the hardware interrupts 8-15 are while the program is in protected mode (they are exceptions otherwise).
pub(super) const IRQ_BASE: u8 = 0x50;
/// Real mode code that the host started returns to this address (a `vmmcall`).
pub(super) const REAL_RET: u16 = 0x910;
pub(super) const HOST_CODE: u16 = 0x08;
const LDT_SELECTOR: u16 = 0x10;

pub struct Dpmi {
    /// The host was asked for (INT 2Fh finds it).
    pub allowed: bool,
    pub active: bool,
    pub bit32: bool,
    /// The LDT, kept here too (the host never trusts what the guest wrote into it).
    pub ldt: Vec<u64>,
    /// The program's own interrupt handlers (selector, offset) by vector, to give back to it.
    pub hooks: Vec<(u16, u32)>,
    /// The exception handlers the program set.
    pub exceptions: [(u16, u32); 32],
    pub memory: Vec<Block>,
    /// Real mode callbacks: (handler selector, offset, call structure selector, offset).
    pub callbacks: [Option<(u16, u32, u16, u32)>; 16],
    pub next: u32,
    /// The real mode environment segment of the PSP (word 2Ch), replaced by a selector while the program runs.
    pub env: u16,
    /// What was interrupted by the host's own switches between the modes, the latest last (dpmi_frames.rs).
    pub frames: Vec<Frame>,
    /// The first of the LDT entries the host keeps for itself: the stack of the handlers, then the real mode stack
    /// of the caller for each level of callbacks.
    pub reserved: usize,
    /// How many programs were waiting for a child when this one switched to protected mode.
    pub depth: usize,
    /// First vector of the interrupt controller while real mode code runs.
    pub real_base: u8,
}

pub struct Block {
    pub handle: u32,
    pub xms: u16,
    pub base: usize,
    pub size: usize,
}

impl Default for Dpmi {
    fn default() -> Dpmi {
        Dpmi {
            allowed: false,
            active: false,
            bit32: false,
            ldt: alloc::vec![0; LDT_ENTRIES],
            hooks: alloc::vec![(0, 0); 256],
            exceptions: [(0, 0); 32],
            memory: Vec::new(),
            callbacks: [None; 16],
            next: 0x1000,
            env: 0,
            frames: Vec::new(),
            reserved: 0,
            depth: 0,
            real_base: 8,
        }
    }
}

/// An 8 byte segment descriptor.
pub fn descriptor(base: u32, limit: u32, access: u8, flags: u8) -> u64 {
    let (limit, flags) = if limit > 0xF_FFFF { (limit >> 12, flags | 8) } else { (limit, flags & !8) };
    (limit & 0xFFFF) as u64
        | (base as u64 & 0xFF_FFFF) << 16
        | (access as u64) << 40
        | ((limit >> 16 & 0xF) as u64 | (flags as u64 & 0xF) << 4) << 48
        | (base as u64 >> 24) << 56
}

/// The parts of a descriptor as the VMCB holds them: attributes, limit (in bytes) and base.
pub(super) fn cached(d: u64) -> (u16, u32, u64) {
    let attributes = (d >> 40 & 0xFF) as u16 | ((d >> 52 & 0xF) as u16) << 8;
    let mut limit = (d & 0xFFFF) as u32 | ((d >> 48 & 0xF) as u32) << 16;
    if d >> 55 & 1 != 0 {
        limit = limit << 12 | 0xFFF;
    }
    (attributes, limit, (d >> 16 & 0xFF_FFFF) | (d >> 56) << 24)
}

/// An interrupt gate: it pushes words for a 16 bit program and dwords for a 32 bit one, as its handlers expect.
pub(super) fn gate(selector: u16, offset: u32, bit32: bool) -> u64 {
    let (kind, high) = if bit32 { (0x8E00u64, (offset >> 16) as u64) } else { (0x8600, 0) };
    (offset & 0xFFFF) as u64 | (selector as u64) << 16 | kind << 32 | high << 48
}

/// The LDT selector of entry `index` (privilege level 0).
pub fn selector(index: usize) -> u16 {
    (index as u16) << 3 | 4
}

impl<H: Host> Dos<H> {
    /// Writes the stubs into the guest's memory (once, when the host is switched on).
    pub(super) fn dpmi_install(&mut self) {
        self.dpmi.allowed = true;
        // the call of the host, then iret (iretd in a 32 bit segment) or retf
        let (stub, far) = (self.machine.call_stub(0xCF), self.machine.call_stub(0xCB));
        let ram = self.machine.memory.ram();
        // one per vector, and three that the program's handlers return to (exception, callback, interrupt)
        for n in 0..259usize {
            let at = HOST + STUBS + n * 4;
            ram[at..at + 4].copy_from_slice(&stub);
        }
        let bios = (BIOS as usize) << 4;
        for n in 0..16 {
            let at = bios + CALLBACKS as usize + n * 4;
            ram[at..at + 4].copy_from_slice(&stub);
        }
        ram[bios + REAL_RET as usize..bios + REAL_RET as usize + 4].copy_from_slice(&stub);
        let at = bios + SWITCH as usize;
        ram[at..at + 4].copy_from_slice(&far);
        self.dpmi_raw_install();
    }

    /// The GDT and the IDT for a program of the kind that switches now.
    fn dpmi_tables(&mut self) {
        let bit32 = self.dpmi.bit32;
        let ram = self.machine.memory.ram();
        for v in 0..256usize {
            let g = gate(HOST_CODE, (STUBS + v * 4) as u32, bit32);
            ram[IDT + v * 8..IDT + v * 8 + 8].copy_from_slice(&g.to_le_bytes());
        }
        let gdt = [0, Self::host_code(bit32), descriptor(LDT as u32, (LDT_ENTRIES * 8 - 1) as u32, 0x82, 0)];
        for (i, d) in gdt.iter().enumerate() {
            ram[GDT + i * 8..GDT + i * 8 + 8].copy_from_slice(&d.to_le_bytes());
        }
    }

    /// The segment of the stubs. Its size decides whether their `iret` takes words or dwords.
    pub(super) fn host_code(bit32: bool) -> u64 {
        descriptor(HOST as u32, 0xFFFF, 0x9A, if bit32 { 4 } else { 0 })
    }

    /// Points the gate of `slot` at a handler.
    pub(super) fn set_gate(&mut self, slot: usize, selector: u16, offset: u32) {
        let g = gate(selector, offset, self.dpmi.bit32);
        let at = IDT + (slot & 0xFF) * 8;
        self.machine.memory.ram()[at..at + 8].copy_from_slice(&g.to_le_bytes());
    }

    /// Protected mode with the host's tables (the segment registers are the caller's to set).
    pub(super) fn protected_tables(&mut self) {
        let m = &mut self.machine;
        m.set_protected(true);
        m.set_descriptor(6, 0, 0, 0x17, GDT as u64);
        m.set_descriptor(7, LDT_SELECTOR, 0x82, (LDT_ENTRIES * 8 - 1) as u32, LDT as u64);
        m.set_descriptor(8, 0, 0, 0x7FF, IDT as u64);
    }

    /// INT 2Fh AX=1687h: is there a DPMI host, and where is its switch entry.
    pub(super) fn dpmi_detect(&mut self) {
        if !self.dpmi.allowed || self.dpmi.active {
            return;
        }
        self.put(Reg::Ax, 0);
        self.put(Reg::Bx, 1); // 32 bit programs are supported
        self.put(Reg::Cx, 3); // a 386
        self.put(Reg::Dx, 0x005A); // version 0.90
        self.put(Reg::Si, 0); // no private data
        self.put(Reg::Es, BIOS);
        self.put(Reg::Di, SWITCH);
    }

    /// The tables, the LDT entry `index` and the same entry in the guest's RAM.
    pub(super) fn ldt_set(&mut self, index: usize, d: u64) {
        if index < LDT_ENTRIES {
            self.dpmi.ldt[index] = d;
            let at = LDT + index * 8;
            self.machine.memory.ram()[at..at + 8].copy_from_slice(&d.to_le_bytes());
        }
    }

    pub(super) fn ldt_alloc(&mut self) -> Option<usize> {
        let index = (1..LDT_ENTRIES).find(|&i| self.dpmi.ldt[i] == 0)?;
        // reserved (not present) until the program sets it up
        self.ldt_set(index, descriptor(0, 0, 0x92, 0));
        Some(index)
    }

    /// The descriptor of a selector the program holds (the LDT only).
    pub(super) fn ldt_get(&self, sel: u16) -> Option<u64> {
        let d = *self.dpmi.ldt.get((sel >> 3) as usize)?;
        (sel & 4 != 0 && sel >> 3 != 0 && d != 0).then_some(d)
    }

    /// Switches the guest to protected mode (the program called the switch entry in real mode).
    pub(super) fn dpmi_switch(&mut self) {
        let (ss, sp) = (self.reg(Reg::Ss), self.reg(Reg::Sp));
        let Some(frame) = self.guest(ss, sp, 4).map(|f| [f[0], f[1], f[2], f[3]]) else {
            return self.fail_exit("DPMI: no return address");
        };
        let (ip, cs) = (u16::from_le_bytes([frame[0], frame[1]]), u16::from_le_bytes([frame[2], frame[3]]));
        self.dpmi.bit32 = self.reg(Reg::Ax) & 1 != 0;
        let (ds, es) = (self.reg(Reg::Ds), self.psp);
        // the first selectors are 16 bit ones for 32 bit programs too (the program makes its own 32 bit descriptors)
        let size = 0;
        let make = |base: u16, limit: u32, access: u8| descriptor((base as u32) << 4, limit, access, size);
        let list = [make(cs, 0xFFFF, 0x9A), make(ss, 0xFFFF, 0x92), make(ds, 0xFFFF, 0x92), make(es, 0xFF, 0x92)];
        let mut chosen = [0u16; 4];
        for (n, d) in list.iter().enumerate() {
            let Some(index) = self.ldt_alloc() else { return self.fail_exit("DPMI: no descriptors") };
            self.ldt_set(index, *d);
            chosen[n] = selector(index);
        }
        // DPMI: the environment segment in the PSP becomes a selector (size from its memory block, at most 64 KiB)
        let psp = self.psp;
        let env = self.guest(psp, 0x2C, 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        if env != 0 {
            let paragraphs = self.guest(env.wrapping_sub(1), 3, 2).map_or(0x1000, |b| u16::from_le_bytes([b[0], b[1]]));
            let limit = (paragraphs.clamp(1, 0x1000) as u32 * 16) - 1;
            let Some(index) = self.ldt_alloc() else { return self.fail_exit("DPMI: no descriptors") };
            self.ldt_set(index, descriptor((env as u32) << 4, limit, 0x92, 0));
            if let Some(b) = self.guest(psp, 0x2C, 2) {
                b.copy_from_slice(&selector(index).to_le_bytes());
            }
        }
        // the host's own entries (set when they are used), at the end of the table
        self.dpmi.reserved = LDT_ENTRIES - 1 - FRAMES;
        for index in self.dpmi.reserved..LDT_ENTRIES {
            self.ldt_set(index, descriptor(0, 0, 0x92, 0));
        }
        self.dpmi.env = env;
        self.dpmi.active = true;
        self.dpmi.depth = self.parents.len();
        self.dpmi_tables();
        self.to_protected();
        let m = &mut self.machine;
        for (reg, sel, d) in
            [(1usize, chosen[0], list[0]), (2, chosen[1], list[1]), (3, chosen[2], list[2]), (0, chosen[3], list[3])]
        {
            let (attributes, limit, base) = cached(d);
            m.set_descriptor(reg, sel, attributes, limit, base);
        }
        m.set_descriptor(4, 0, 0x93, 0xFFFF, 0);
        m.set_descriptor(5, 0, 0x93, 0xFFFF, 0);
        m.set_eip(ip as u32);
        m.set_esp(sp.wrapping_add(4) as u32);
        let flags = m.eflags() & !1;
        m.set_eflags(flags);
    }

    /// Back to real mode: the program ended (another one started it and goes on).
    pub(super) fn dpmi_leave(&mut self) {
        if !self.dpmi.active {
            return;
        }
        self.dpmi.active = false;
        let (psp, env) = (self.psp, core::mem::take(&mut self.dpmi.env));
        if env != 0 {
            if let Some(b) = self.guest(psp, 0x2C, 2) {
                b.copy_from_slice(&env.to_le_bytes());
            }
        }
        self.to_real();
        self.dpmi.frames.clear();
        for block in core::mem::take(&mut self.dpmi.memory) {
            self.xms.release(block.xms);
        }
        for i in 0..LDT_ENTRIES {
            self.dpmi.ldt[i] = 0;
        }
        self.dpmi.hooks.iter_mut().for_each(|h| *h = (0, 0));
        self.dpmi.callbacks = [None; 16];
        self.dpmi.exceptions = [(0, 0); 32];
    }

    pub(super) fn fail_exit(&mut self, message: &str) {
        self.out(message.as_bytes());
        self.exit = Some(0xFF);
    }

    /// A stub of the host was called: software interrupt, exception or hardware interrupt.
    pub(super) fn pm_call(&mut self, ip: u16) {
        let vector = (ip as usize).wrapping_sub(STUBS) / 4;
        match vector {
            0x31 => self.int31(),
            0x10..=0x17 | 0x1A | 0x20 | 0x21 | 0x29 | 0x2F | 0x33 => self.service(vector as u8),
            // not exceptions but BIOS vectors that programs hook and chain to (INT 1Bh, 1Ch), or call
            0x18..=0x1F => self.reflect_software(vector),
            256 => self.exception_return(),
            257 => self.callback_return(),
            258 => self.interrupt_return(),
            super::dpmi_raw::RAW_VECTOR => self.raw_to_real(),
            v if (IRQ_BASE as usize..IRQ_BASE as usize + 8).contains(&v) => self.irq_unhooked(v as u8 - IRQ_BASE),
            v if v < 0x20 => {
                // the stub's gate pushed (error code for 8 and 10-14, 17), EIP, CS, EFLAGS of the faulting instruction
                let with_error = matches!(v, 8 | 10..=14 | 17);
                let pushed = |s: &mut Self, n: usize| s.pushed(n).unwrap_or(0);
                if self.exception_deliver(v, with_error) {
                    return;
                }
                let first = with_error as usize;
                let (error, eip, cs) =
                    (if with_error { pushed(self, 0) } else { 0 }, pushed(self, first), pushed(self, first + 1));
                let text = alloc::format!("\nDPMI: exception {v:02X} (error {error:X}) at {cs:04X}:{eip:08X}\n");
                let code = self
                    .ldt_get(cs as u16)
                    .map(|d| cached(d).2 as usize + eip as usize)
                    .and_then(|a| self.machine.memory.ram().get(a.saturating_sub(8)..a + 8).map(|b| b.to_vec()));
                let regs = (
                    self.machine.eax(),
                    self.machine.ebx(),
                    self.machine.ecx(),
                    self.machine.edx(),
                    self.machine.esi(),
                    self.machine.edi(),
                );
                let text = alloc::format!(
                    "{text}code {code:02x?}\nregs {regs:x?} ds {:x} es {:x}\n",
                    self.reg(Reg::Ds),
                    self.reg(Reg::Es)
                );
                self.fail_exit(&text);
            }
            v if v < 256 => self.reflect_software(v),
            _ => {}
        }
    }

    /// The memory at `selector:offset` of the program (all `length` bytes inside the segment and the RAM).
    pub(super) fn client(&mut self, segment: u16, offset: impl Into<u32>, length: usize) -> Option<&mut [u8]> {
        let offset: u32 = offset.into();
        if !self.machine.protected() || self.rm_call {
            return self.guest(segment, u16::try_from(offset).ok()?, length);
        }
        self.selected(segment, offset, length)
    }

    /// The memory at `selector:offset` by the program's descriptors, whatever mode the CPU is in.
    pub(super) fn selected(&mut self, segment: u16, offset: u32, length: usize) -> Option<&mut [u8]> {
        let (_, limit, base) = cached(self.ldt_get(segment)?);
        let end = (offset as usize).checked_add(length)?;
        if length > 0 && end - 1 > limit as usize {
            return None;
        }
        let start = (base as usize).checked_add(offset as usize)?;
        self.linear(start, length)
    }
}
