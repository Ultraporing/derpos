//! The INT 31h services of the DPMI host: descriptors, interrupt vectors, version, memory.

use super::dpmi::{Block, HOST_CODE, LDT_ENTRIES, STUBS, descriptor, selector};
use super::dpmi_exc::is_code;
use super::dpmi_rm::RealCall;
use super::{Dos, Host};
use crate::vm::Reg;

// error codes
const UNSUPPORTED: u16 = 0x8001;
const NO_RESOURCES: u16 = 0x8011;
const NO_CALLBACKS: u16 = 0x8015;
const INVALID_SELECTOR: u16 = 0x8022;
const INVALID_VALUE: u16 = 0x8021;
const NO_MEMORY: u16 = 0x8013;
const INVALID_HANDLE: u16 = 0x8023;

impl<H: Host> Dos<H> {
    pub(super) fn fail31(&mut self, code: u16) {
        self.put(Reg::Ax, code);
        self.carry(true);
    }

    /// The selector in BX, if it is one the program owns.
    fn bx_descriptor(&mut self) -> Option<(usize, u64)> {
        let sel = self.reg(Reg::Bx);
        self.ldt_get(sel).map(|d| ((sel >> 3) as usize, d))
    }

    pub(super) fn int31(&mut self) {
        self.carry(false);
        let ax = self.reg(Reg::Ax);
        let m = &self.machine;
        let (ebx, ecx, edx, edi) = (m.ebx(), m.ecx(), m.edx(), m.edi());
        match ax {
            // allocate CX descriptors in a row
            0x0000 => {
                let count = ecx as u16 as usize;
                let run = (1..LDT_ENTRIES)
                    .find(|&i| i + count <= LDT_ENTRIES && (i..i + count).all(|j| self.dpmi.ldt[j] == 0));
                match run {
                    Some(first) if count > 0 => {
                        for j in first..first + count {
                            self.ldt_set(j, descriptor(0, 0, 0x92, 0));
                        }
                        self.put(Reg::Ax, selector(first));
                    }
                    _ => self.fail31(NO_RESOURCES),
                }
            }
            0x0001 => match self.bx_descriptor() {
                Some((i, _)) => self.ldt_set(i, 0),
                None => self.fail31(INVALID_SELECTOR),
            },
            // a selector for the real mode segment BX
            0x0002 => match self.ldt_alloc() {
                Some(i) => {
                    self.ldt_set(i, descriptor((ebx as u16 as u32) << 4, 0xFFFF, 0x92, 0));
                    self.put(Reg::Ax, selector(i));
                }
                None => self.fail31(NO_RESOURCES),
            },
            0x0003 => self.put(Reg::Ax, 8),
            0x0006 => match self.bx_descriptor() {
                Some((_, d)) => {
                    let base = (d >> 16 & 0xFF_FFFF) as u32 | ((d >> 56) as u32) << 24;
                    self.machine.set_ecx(base >> 16);
                    self.machine.set_edx(base & 0xFFFF);
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            0x0007 => match self.bx_descriptor() {
                Some((i, d)) => {
                    let base = (ecx & 0xFFFF) << 16 | edx & 0xFFFF;
                    self.ldt_set(
                        i,
                        d & !(0xFF_FFFFu64 << 16 | 0xFFu64 << 56)
                            | (base as u64 & 0xFF_FFFF) << 16
                            | (base as u64 >> 24) << 56,
                    );
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            0x0008 => match self.bx_descriptor() {
                Some((i, d)) => {
                    let limit = (ecx & 0xFFFF) << 16 | edx & 0xFFFF;
                    let (access, flags) = ((d >> 40) as u8, (d >> 52) as u8 & 7);
                    let base = (d >> 16 & 0xFF_FFFF) as u32 | ((d >> 56) as u32) << 24;
                    self.ldt_set(i, descriptor(base, limit, access, flags));
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            // access rights: CL the access byte, CH the flags
            0x0009 => match self.bx_descriptor() {
                Some((i, d)) => {
                    // ring 0 whatever the program asks for, as in 000Ch
                    let (access, flags) = ((ecx as u8 | 0x10) & !0x60, (ecx >> 8) as u8 & 0xF0);
                    let n = d & !(0xFFu64 << 40 | 0xF0u64 << 48) | (access as u64) << 40 | (flags as u64) << 48;
                    self.ldt_set(i, n);
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            // an alias (data selector) of a code selector
            0x000A => match (self.bx_descriptor(), self.ldt_alloc()) {
                (Some((_, d)), Some(i)) => {
                    self.ldt_set(i, d & !(0xFFu64 << 40) | 0x92u64 << 40);
                    self.put(Reg::Ax, selector(i));
                }
                (None, _) => self.fail31(INVALID_SELECTOR),
                _ => self.fail31(NO_RESOURCES),
            },
            0x000B => match self.bx_descriptor() {
                Some((_, d)) => {
                    let es = self.reg(Reg::Es);
                    match self.client(es, self.offset(edi), 8) {
                        Some(out) => out.copy_from_slice(&d.to_le_bytes()),
                        None => self.fail31(INVALID_VALUE),
                    }
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            0x000C => match self.bx_descriptor() {
                Some((i, _)) => {
                    let es = self.reg(Reg::Es);
                    let raw =
                        self.client(es, self.offset(edi), 8).map(|b| u64::from_le_bytes(b[..8].try_into().unwrap()));
                    match raw {
                        // the program may not make a descriptor of a system kind, nor one above ring 0
                        Some(d) if d >> 44 & 1 != 0 => self.ldt_set(i, d & !(3u64 << 45) | 1 << 47),
                        _ => self.fail31(INVALID_VALUE),
                    }
                }
                None => self.fail31(INVALID_SELECTOR),
            },
            // real mode callbacks (dpmi_frames.rs): the handler DS:(E)SI, its call structure ES:(E)DI
            0x0303 => {
                let (ds, es) = (self.reg(Reg::Ds), self.reg(Reg::Es));
                let (esi, edi) = (self.offset(self.machine.esi()), self.offset(edi));
                if !self.ldt_get(ds).is_some_and(is_code) || self.ldt_get(es).is_none() {
                    return self.fail31(INVALID_SELECTOR);
                }
                match self.dpmi.callbacks.iter().position(|c| c.is_none()) {
                    Some(n) => {
                        self.dpmi.callbacks[n] = Some((ds, esi, es, edi));
                        self.machine.set_ecx(super::BIOS as u32);
                        self.machine.set_edx(super::dpmi::CALLBACKS as u32 + n as u32 * 4);
                    }
                    None => self.fail31(NO_CALLBACKS),
                }
            }
            0x0304 => {
                let n = (edx as u16).wrapping_sub(super::dpmi::CALLBACKS) as usize / 4;
                if ecx as u16 == super::BIOS && n < 16 && self.dpmi.callbacks[n].take().is_some() {
                } else {
                    self.fail31(INVALID_VALUE);
                }
            }
            0x0100 => self.dos_memory_alloc(ebx as u16),
            0x0101 => self.dos_memory_free(edx as u16),
            0x0300..=0x0302 => {
                let es = self.reg(Reg::Es);
                let kind = match ax {
                    0x0300 => RealCall::Interrupt(ebx as u8),
                    0x0301 => RealCall::Far,
                    _ => RealCall::Iret,
                };
                self.real_call(kind, es, self.offset(edi));
            }
            // real mode interrupt vectors
            0x0200 => {
                let v = ebx as u8 as usize;
                let ram = self.machine.memory.ram();
                let (ip, cs) = (
                    u16::from_le_bytes([ram[v * 4], ram[v * 4 + 1]]),
                    u16::from_le_bytes([ram[v * 4 + 2], ram[v * 4 + 3]]),
                );
                self.machine.set_ecx(cs as u32);
                self.machine.set_edx(ip as u32);
            }
            0x0201 => {
                let v = ebx as u8 as usize;
                let ram = self.machine.memory.ram();
                ram[v * 4..v * 4 + 2].copy_from_slice(&(edx as u16).to_le_bytes());
                ram[v * 4 + 2..v * 4 + 4].copy_from_slice(&(ecx as u16).to_le_bytes());
            }
            // exception handlers: a fault calls the program's handler (dpmi_exc.rs); without one it ends the program
            0x0202 => {
                let v = ebx as u8 as usize;
                if v >= 0x20 {
                    return self.fail31(INVALID_VALUE);
                }
                let (sel, off) = self.dpmi.exceptions[v];
                if sel == 0 {
                    self.machine.set_ecx(HOST_CODE as u32);
                    self.machine.set_edx((STUBS + v * 4) as u32);
                } else {
                    self.machine.set_ecx(sel as u32);
                    self.machine.set_edx(off);
                }
            }
            0x0203 => {
                let (v, sel) = (ebx as u8 as usize, ecx as u16);
                if v >= 0x20 {
                    return self.fail31(INVALID_VALUE);
                }
                // what 0202 gave for a vector without a handler takes the handler away again
                if (sel, self.offset(edx)) == (HOST_CODE, (STUBS + v * 4) as u32) {
                    self.dpmi.exceptions[v] = (0, 0);
                } else if self.ldt_get(sel).is_some() {
                    self.dpmi.exceptions[v] = (sel, self.offset(edx));
                } else {
                    self.fail31(INVALID_SELECTOR);
                }
            }
            // protected mode interrupt vectors: the program's handler is the gate itself (dpmi_irq.rs)
            0x0204 => {
                let (sel, offset) = self.pm_vector(ebx as u8);
                self.machine.set_ecx(sel as u32);
                self.machine.set_edx(offset);
            }
            0x0205 => {
                if !self.set_pm_vector(ebx as u8, ecx as u16, edx) {
                    self.fail31(INVALID_SELECTOR);
                }
            }
            0x0305 => self.state_save_addresses(),
            0x0306 => self.raw_switch_addresses(),
            0x0400 => {
                self.put(Reg::Ax, 0x005A);
                self.machine.set_ebx(3); // 32 bit programs, interrupts reflected in real mode, no virtual memory
                self.put(Reg::Cx, 3);
                self.put(Reg::Dx, 0x0870); // master base 8, slave base 70h
            }
            // free memory
            0x0500 => {
                let es = self.reg(Reg::Es);
                let free = self.xms.free_bytes() as u32;
                if let Some(out) = self.client(es, self.offset(edi), 0x30) {
                    out.fill(0xFF);
                    out[0..4].copy_from_slice(&free.to_le_bytes());
                    out[4..8].copy_from_slice(&(free / 4096).to_le_bytes());
                }
            }
            0x0501 => {
                let size = (ebx as u16 as usize) << 16 | ecx as u16 as usize;
                match self.xms.take(size) {
                    Some((xms, base)) => {
                        self.dpmi.next += 1;
                        let handle = self.dpmi.next;
                        self.dpmi.memory.push(Block { handle, xms, base, size });
                        self.machine.set_ebx((base >> 16) as u32);
                        self.machine.set_ecx(base as u16 as u32);
                        self.machine.set_esi(handle >> 16);
                        self.machine.set_edi(handle & 0xFFFF);
                    }
                    None => self.fail31(NO_MEMORY),
                }
            }
            0x0502 => {
                let handle = (self.machine.esi() & 0xFFFF) << 16 | self.machine.edi() & 0xFFFF;
                match self.dpmi.memory.iter().position(|b| b.handle == handle) {
                    Some(i) => {
                        let block = self.dpmi.memory.remove(i);
                        self.xms.release(block.xms);
                    }
                    None => self.fail31(INVALID_HANDLE),
                }
            }
            // locking and paging hints need nothing here: the memory is never swapped
            0x0600..=0x0603 | 0x0702 | 0x0703 => {}
            0x0604 => {
                self.machine.set_ebx(0);
                self.machine.set_ecx(4096);
            }
            // a physical address: only the frame buffer of the VESA modes exists, and it is where it is
            0x0800 => {
                let (address, size) =
                    ((ebx & 0xFFFF) << 16 | ecx & 0xFFFF, (self.machine.esi() & 0xFFFF) << 16 | edi & 0xFFFF);
                if !super::vbe::in_video_memory(address as usize, size as usize) {
                    self.fail31(INVALID_VALUE);
                }
            }
            0x0801 => {}
            0x0900..=0x0902 => self.virtual_interrupts(ax as u8),
            _ => self.fail31(UNSUPPORTED),
        }
    }

    /// An offset register of the program: 32 bits for 32 bit programs, 16 for the others.
    fn offset(&self, value: u32) -> u32 {
        if self.dpmi.bit32 { value } else { value & 0xFFFF }
    }
}
