//! DPMI: calls into the real mode side (INT 31h 0300-0302) and DOS memory (0100-0102).
//!
//! The DOS services are the host's own code, so a call of a real mode interrupt vector that still points to the
//! host's BIOS stubs runs the service at once, with the registers of the call structure and real mode segments (the
//! program's descriptors are put back afterwards). Real mode code of the program itself cannot be run this way yet.

use super::dpmi::{descriptor, selector};
use super::{BIOS, Dos, Host};
use crate::vm::Reg;

const NO_MEMORY: u16 = 0x8012;
const INVALID_SELECTOR: u16 = 0x8022;
const UNSUPPORTED: u16 = 0x8001;
const CALL_STRUCT: usize = 50;

impl<H: Host> Dos<H> {
    /// 0100: a block of DOS memory, `bx` paragraphs: segment in AX, selector in DX.
    pub(super) fn dos_memory_alloc(&mut self, paragraphs: u16) {
        let gaps = self.gaps();
        let found = gaps.iter().find(|g| g.1 >= paragraphs).copied();
        match (found, self.ldt_alloc()) {
            (Some((start, _)), Some(index)) if paragraphs > 0 => {
                self.blocks.push((start, paragraphs));
                let limit = (paragraphs as u32 * 16).saturating_sub(1).min(0xFFFF);
                let size = if self.dpmi.bit32 { 4 } else { 0 };
                self.ldt_set(index, descriptor((start as u32) << 4, limit, 0x92, size));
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

    /// 0300: the real mode interrupt `vector` with the registers of the call structure at ES:EDI.
    pub(super) fn simulate_interrupt(&mut self, vector: u8, structure: u16, offset: u16) {
        let Some(raw) = self.client(structure, offset, CALL_STRUCT).map(|b| b.to_vec()) else {
            self.put(Reg::Ax, 0x8021);
            return self.carry(true);
        };
        let ivt = (vector as usize) * 4;
        let ram = self.machine.memory.ram();
        let (ip, cs) = (u16::from_le_bytes([ram[ivt], ram[ivt + 1]]), u16::from_le_bytes([ram[ivt + 2], ram[ivt + 3]]));
        if cs != BIOS || ip as usize != ivt {
            // the program's own real mode handler: needs real execution
            self.put(Reg::Ax, UNSUPPORTED);
            return self.carry(true);
        }
        let d = |at: usize| u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        let w = |at: usize| u16::from_le_bytes([raw[at], raw[at + 1]]);
        // the program's state, to put back
        let saved: [(u16, u16, u32, u64); 6] = core::array::from_fn(|i| self.machine.descriptor(i));
        let regs = [
            self.machine.eax(),
            self.machine.ebx(),
            self.machine.ecx(),
            self.machine.edx(),
            self.machine.esi(),
            self.machine.edi(),
        ];
        let bp = self.reg(Reg::Bp);
        let m = &mut self.machine;
        m.set_eax(d(28));
        m.set_ebx(d(16));
        m.set_ecx(d(24));
        m.set_edx(d(20));
        m.set_esi(d(4));
        m.set_edi(d(0));
        m.set(Reg::Bp, d(8) as u16);
        for (i, seg) in [(0usize, w(34)), (3, w(36)), (4, w(38)), (5, w(40))] {
            m.set_descriptor(i, seg, 0x93, 0xFFFF, (seg as u64) << 4);
        }
        self.rm_flags = Some(w(32));
        self.rm_call = true;
        self.service(vector);
        self.rm_call = false;
        let flags = self.rm_flags.take().unwrap_or(0);
        let m = &self.machine;
        let mut out = raw.clone();
        let mut put = |at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0, m.edi());
        put(4, m.esi());
        put(8, m.get(Reg::Bp) as u32);
        put(16, m.ebx());
        put(20, m.edx());
        put(24, m.ecx());
        put(28, m.eax());
        out[32..34].copy_from_slice(&flags.to_le_bytes());
        for (at, i) in [(34usize, 0usize), (36, 3), (38, 4), (40, 5)] {
            out[at..at + 2].copy_from_slice(&m.descriptor(i).0.to_le_bytes());
        }
        // back to the program's registers
        let m = &mut self.machine;
        for (i, s) in saved.iter().enumerate() {
            m.set_descriptor(i, s.0, s.1, s.2, s.3);
        }
        m.set_eax(regs[0]);
        m.set_ebx(regs[1]);
        m.set_ecx(regs[2]);
        m.set_edx(regs[3]);
        m.set_esi(regs[4]);
        m.set_edi(regs[5]);
        m.set(Reg::Bp, bp);
        if let Some(target) = self.client(structure, offset, CALL_STRUCT) {
            target.copy_from_slice(&out);
        }
        self.carry(false);
    }
}
