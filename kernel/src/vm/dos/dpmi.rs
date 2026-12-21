//! A DPMI 0.9 host for protected mode programs (DJGPP, Watcom with DOS/32 or PMODE/W in DPMI mode).
//!
//! The program finds the host with INT 2Fh AX=1687h and calls its switch entry; the host then puts the guest CPU
//! into protected mode (at privilege level 0: the nested page tables, not the guest's rings, contain it). The host
//! owns the GDT, the IDT and the LDT, which live in the BIOS segment of the guest; every IDT gate leads to a stub
//! `vmmcall; iretd`, so software interrupts and exceptions end up in the host (`pm_call`). The program's own selectors
//! are LDT entries the host hands out (INT 31h) and checks again on every access (`client`).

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
/// The real mode addresses given out as callbacks (16 stubs of one `iret`, four bytes apart).
pub(super) const CALLBACKS: u16 = 0xA00;
/// Where the hardware interrupts 8-15 are while the program is in protected mode (they are exceptions otherwise).
pub(super) const IRQ_BASE: u8 = 0x50;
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
    /// The exception handlers the program set (kept, not run yet).
    pub exceptions: [(u16, u32); 32],
    pub memory: Vec<Block>,
    /// Real mode callbacks: (handler selector, offset, call structure selector, offset).
    pub callbacks: [Option<(u16, u32, u16, u32)>; 16],
    pub next: u32,
    /// The real mode environment segment of the PSP (word 2Ch), replaced by a selector while the program runs.
    pub env: u16,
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

fn gate(offset: u32) -> u64 {
    (offset & 0xFFFF) as u64 | (HOST_CODE as u64) << 16 | 0x8E00u64 << 32 | ((offset >> 16) as u64) << 48
}

/// The LDT selector of entry `index` (privilege level 0).
pub fn selector(index: usize) -> u16 {
    (index as u16) << 3 | 4
}

impl<H: Host> Dos<H> {
    /// Writes the stubs, the GDT and the IDT into the guest's memory (once, when the host is switched on).
    pub(super) fn dpmi_install(&mut self) {
        self.dpmi.allowed = true;
        let ram = self.machine.memory.ram();
        for v in 0..256usize {
            let at = HOST + STUBS + v * 4;
            ram[at..at + 4].copy_from_slice(&[0x0F, 0x01, 0xD9, 0xCF]); // vmmcall; iretd
            let g = gate((STUBS + v * 4) as u32);
            ram[IDT + v * 8..IDT + v * 8 + 8].copy_from_slice(&g.to_le_bytes());
        }
        let gdt = [
            0,
            descriptor(HOST as u32, 0xFFFF, 0x9A, 4),
            descriptor(LDT as u32, (LDT_ENTRIES * 8 - 1) as u32, 0x82, 0),
        ];
        for (i, d) in gdt.iter().enumerate() {
            ram[GDT + i * 8..GDT + i * 8 + 8].copy_from_slice(&d.to_le_bytes());
        }
        for n in 0..16 {
            ram[((BIOS as usize) << 4) + CALLBACKS as usize + n * 4] = 0xCF; // iret
        }
        let at = HOST + super::dpmi_exc::EXC_RET;
        ram[at..at + 4].copy_from_slice(&[0x0F, 0x01, 0xD9, 0xCF]); // the exception handlers return here
        let at = (BIOS as usize) << 4 | SWITCH as usize;
        ram[at..at + 4].copy_from_slice(&[0x0F, 0x01, 0xD9, 0xCB]);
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
        self.dpmi.env = env;
        self.dpmi.active = true;
        let m = &mut self.machine;
        m.set_protected(true);
        m.set_descriptor(6, 0, 0, 0x17, GDT as u64);
        m.set_descriptor(7, LDT_SELECTOR, 0x82, (LDT_ENTRIES * 8 - 1) as u32, LDT as u64);
        m.set_descriptor(8, 0, 0, 0x7FF, IDT as u64);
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
        self.timer.base = IRQ_BASE;
    }

    /// Back to real mode: the program ended.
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
        let m = &mut self.machine;
        m.set_protected(false);
        for (i, access) in [0x93u16, 0x9B, 0x93, 0x93, 0x93, 0x93].into_iter().enumerate() {
            m.set_descriptor(i, 0, access, 0xFFFF, 0);
        }
        m.set_descriptor(6, 0, 0, 0xFFFF, 0);
        m.set_descriptor(8, 0, 0, 0x3FF, 0);
        self.timer.base = 8;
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
            0x10 | 0x11 | 0x12 | 0x13 | 0x15 | 0x16 | 0x1A | 0x20 | 0x21 | 0x29 | 0x2F | 0x33 => {
                self.service(vector as u8)
            }
            256 => self.exception_return(),
            v if v as u8 >= IRQ_BASE && (v as u8) < IRQ_BASE + 8 => self.pic_eoi(),
            v if v < 0x20 => {
                // the stub's gate pushed (error code for 8 and 10-14, 17), EIP, CS, EFLAGS of the faulting instruction
                let with_error = matches!(v, 8 | 10..=14 | 17);
                let (ss, esp) = (self.machine.descriptor(2).3 as usize, self.machine.esp() as usize);
                let dword = |s: &mut Self, n: usize| {
                    let at = ss.wrapping_add(esp).wrapping_add(n * 4);
                    s.machine.memory.ram().get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                };
                if self.exception_deliver(v, with_error) {
                    return;
                }
                let first = with_error as usize;
                let (error, eip, cs) =
                    (if with_error { dword(self, 0) } else { 0 }, dword(self, first), dword(self, first + 1));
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
            _ => {}
        }
    }

    /// The memory at `selector:offset` of the program (all `length` bytes inside the segment and the RAM).
    pub(super) fn client(&mut self, segment: u16, offset: impl Into<u32>, length: usize) -> Option<&mut [u8]> {
        let offset: u32 = offset.into();
        if !self.machine.protected() || self.rm_call {
            return self.guest(segment, u16::try_from(offset).ok()?, length);
        }
        let (_, limit, base) = cached(self.ldt_get(segment)?);
        let end = (offset as usize).checked_add(length)?;
        if length > 0 && end - 1 > limit as usize {
            return None;
        }
        let start = (base as usize).checked_add(offset as usize)?;
        self.machine.memory.ram().get_mut(start..start.checked_add(length)?)
    }
}
