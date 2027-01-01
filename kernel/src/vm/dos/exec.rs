//! EXEC (INT 21h, 4Bh): a program starts another one and gets control back when it ends. The parent's registers,
//! PSP, transfer area and memory blocks are kept; the child gets the largest free block. Only "load and execute"
//! (AL=0) is served; overlays and the other forms fail.

use super::int21::{ACCESS_DENIED, FILE_NOT_FOUND, NO_MEMORY};
use super::{Dos, Host};
use crate::vm::Reg;
use alloc::string::String;
use alloc::vec::Vec;

const REGISTERS: [Reg; 14] = [
    Reg::Ax,
    Reg::Bx,
    Reg::Cx,
    Reg::Dx,
    Reg::Si,
    Reg::Di,
    Reg::Bp,
    Reg::Sp,
    Reg::Flags,
    Reg::Es,
    Reg::Cs,
    Reg::Ss,
    Reg::Ds,
    Reg::Ip,
];
/// How deep programs may start programs.
const DEPTH: usize = 8;

pub struct Parent {
    registers: [u16; 14],
    psp: u16,
    dta: (u16, u16),
    blocks: Vec<(u16, u16)>,
    /// The host's mode switches that were under way (dpmi_frames.rs).
    frames: usize,
}

impl<H: Host> Dos<H> {
    /// The end of the running program: back to its parent, or the end of the whole run.
    pub(super) fn end_program(&mut self, code: u8) {
        self.packet_program_ended();
        // a protected mode program that another one started: the parent goes on in real mode
        if self.dpmi.active && !self.parents.is_empty() && self.parents.len() == self.dpmi.depth {
            self.dpmi_leave();
        }
        let Some(parent) = self.parents.pop() else {
            self.exit = Some(code);
            return;
        };
        // a child of a protected mode program ended: back to the mode and level it was started in
        self.dpmi.frames.truncate(parent.frames);
        if self.machine.protected() {
            self.to_real();
        }
        for (register, value) in REGISTERS.into_iter().zip(parent.registers) {
            self.put(register, value);
        }
        self.psp = parent.psp;
        self.dta = parent.dta;
        self.blocks = parent.blocks;
        self.child_code = code as u16;
        self.put(Reg::Ax, 0);
        self.done();
    }

    pub(super) fn exec(&mut self) {
        // a protected mode program starts others through a real mode call (INT 31h 0300)
        if self.al() != 0 || self.in_protected() {
            return self.fail(1); // invalid function
        }
        let (es, bx) = (self.reg(Reg::Es), self.reg(Reg::Bx));
        let Some(path) = self.path() else { return self.fail(FILE_NOT_FOUND) };
        let Some(program) = self.host.read_file(&path) else { return self.fail(FILE_NOT_FOUND) };
        if self.parents.len() >= DEPTH {
            return self.fail(ACCESS_DENIED);
        }
        // the parameter block: environment, command tail (far pointer)
        let Some(block) = self.guest(es, bx, 6).map(|b| [b[2], b[3], b[4], b[5]]) else {
            return self.fail(ACCESS_DENIED);
        };
        let (offset, segment) = (u16::from_le_bytes([block[0], block[1]]), u16::from_le_bytes([block[2], block[3]]));
        let mut args = String::new();
        if let Some(tail) = self.guest(segment, offset, 128).map(|t| t.to_vec()) {
            let length = (tail[0] as usize).min(126);
            args = tail[1..1 + length].iter().filter(|b| (32..127).contains(*b)).map(|&b| b as char).collect();
        }
        let Some((start, length)) = self.gaps().into_iter().max_by_key(|g| g.1).filter(|g| g.1 > 0x20) else {
            self.put(Reg::Bx, 0);
            return self.fail(NO_MEMORY);
        };
        let parent = Parent {
            registers: REGISTERS.map(|r| self.reg(r)),
            psp: self.psp,
            dta: self.dta,
            blocks: self.blocks.clone(),
            frames: self.dpmi.frames.len(),
        };
        let name = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_ascii_uppercase();
        match self.load_at(start, length, &program, &name, args.trim_start()) {
            Ok(()) => self.parents.push(parent),
            Err(_) => {
                // nothing of the child may stay: the parent goes on with its own state
                self.psp = parent.psp;
                self.dta = parent.dta;
                self.blocks = parent.blocks;
                self.fail(11); // bad format
            }
        }
    }
}
