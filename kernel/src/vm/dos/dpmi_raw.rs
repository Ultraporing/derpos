//! DPMI: raw mode switches (INT 31h 0306) and the state save/restore procedures (0305).
//!
//! A raw switch is a far jump to an address of the host: a `vmmcall` there takes the new registers from the program
//! (DS, ES, SS, (E)SP, CS, (E)IP in AX, CX, DX, (E)BX, SI, (E)DI) and goes on in the other mode; FS and GS become null.
//! The host keeps no state of a mode between switches, so the save/restore buffer is empty and both procedures only
//! return.

use super::dpmi::{HOST, HOST_CODE, STUBS};
use super::dpmi_exc::{FLAGS_MASK, is_code, is_stack};
use super::{BIOS, Dos, Host};
use crate::vm::Reg;

/// Real mode addresses (BIOS segment): where a program jumps to switch to protected mode, and the save procedure.
pub(super) const RAW_REAL: u16 = 0x920;
const SAVE_REAL: u16 = 0x928;
/// The same in protected mode (offsets in the host code segment, behind the stubs).
pub(super) const RAW_VECTOR: usize = 259;
const RAW_PROTECTED: usize = STUBS + RAW_VECTOR * 4;
const SAVE_PROTECTED: usize = STUBS + 260 * 4;

/// The registers a raw switch takes from the program.
struct Target {
    ds: u16,
    es: u16,
    ss: u16,
    sp: u32,
    cs: u16,
    ip: u32,
}

impl<H: Host> Dos<H> {
    /// Writes the stubs of the raw switches and of the save/restore procedures (with the other stubs).
    pub(super) fn dpmi_raw_install(&mut self) {
        const SWITCH: [u8; 3] = [0x0F, 0x01, 0xD9]; // vmmcall
        const RETF: u8 = 0xCB;
        let bios = (BIOS as usize) << 4;
        let ram = self.machine.memory.ram();
        for at in [bios + RAW_REAL as usize, HOST + RAW_PROTECTED] {
            ram[at..at + SWITCH.len()].copy_from_slice(&SWITCH);
        }
        ram[bios + SAVE_REAL as usize] = RETF;
        ram[HOST + SAVE_PROTECTED] = RETF;
    }

    /// 0305: no state to keep (AX = 0), the procedures for real and protected mode.
    pub(super) fn state_save_addresses(&mut self) {
        self.put(Reg::Ax, 0);
        self.host_addresses(SAVE_REAL, SAVE_PROTECTED);
    }

    /// 0306: the raw switch from real mode (BX:CX) and from protected mode (SI:(E)DI).
    pub(super) fn raw_switch_addresses(&mut self) {
        self.host_addresses(RAW_REAL, RAW_PROTECTED);
    }

    fn host_addresses(&mut self, real: u16, protected: usize) {
        self.put(Reg::Bx, BIOS);
        self.put(Reg::Cx, real);
        self.put(Reg::Si, HOST_CODE);
        self.machine.set_edi(protected as u32);
    }

    fn raw_target(&self) -> Target {
        let wide = |v: u32| if self.dpmi.bit32 { v } else { v & 0xFFFF };
        Target {
            ds: self.reg(Reg::Ax),
            es: self.reg(Reg::Cx),
            ss: self.reg(Reg::Dx),
            sp: wide(self.machine.ebx()),
            cs: self.reg(Reg::Si),
            ip: wide(self.machine.edi()),
        }
    }

    /// The jump of real mode code: protected mode at the selectors it named, which must be the program's own.
    pub(super) fn raw_to_protected(&mut self) {
        let t = self.raw_target();
        if !self.ldt_get(t.cs).is_some_and(is_code) || !self.ldt_get(t.ss).is_some_and(is_stack) {
            return self.fail_exit("DPMI: a raw mode switch to selectors that are none");
        }
        let flags = self.machine.eflags();
        self.to_protected();
        self.load_selector(1, t.cs);
        self.load_selector(2, t.ss);
        self.load_selector(3, t.ds);
        self.load_selector(0, t.es);
        for i in [4, 5] {
            self.machine.set_descriptor(i, 0, 0, 0, 0);
        }
        self.machine.set_esp(t.sp);
        self.machine.set_eip(t.ip);
        self.machine.set_eflags(flags & FLAGS_MASK);
    }

    /// The jump of protected mode code: real mode at the segments it named.
    pub(super) fn raw_to_real(&mut self) {
        let t = self.raw_target();
        let flags = self.machine.eflags();
        self.to_real();
        for (index, segment) in [(0, t.es), (1, t.cs), (2, t.ss), (3, t.ds), (4, 0), (5, 0)] {
            self.real_segment(index, segment);
        }
        self.machine.set_esp(t.sp & 0xFFFF);
        self.machine.set_eip(t.ip & 0xFFFF);
        self.machine.set_eflags(flags & FLAGS_MASK);
    }
}
