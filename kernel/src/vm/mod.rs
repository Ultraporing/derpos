//! Virtual machines with AMD-V (SVM) and nested paging. A guest is hostile input: it sees only its own memory,
//! every port, MSR and virtualisation instruction leaves the guest, and what it hands over is checked.

pub mod guest;
mod memory;
mod svm;
mod test;

pub mod dos;

pub use svm::available;
pub use test::vmtest;

use memory::Memory;
use svm::{Control, Registers};

/// Why the guest stopped.
pub enum Exit {
    /// It wrote these `bytes` (1, 2 or 4) to a port.
    Out {
        port: u16,
        value: u32,
        bytes: u8,
    },
    /// It reads from a port; `answer` gives it the value.
    In {
        port: u16,
        bytes: u8,
    },
    Halt,
    /// VMMCALL at `cs:ip` (the services of the host: the guest's interrupt stubs).
    Call {
        cs: u16,
        ip: u16,
    },
    /// The guest is about to execute an IRET and the host asked to see that (see `watch_iret`).
    Iret,
    /// An interrupt for the host arrived (already handled): just run again.
    Interrupted,
    /// Anything else, by its SVM exit code.
    Other(u64),
}

#[derive(Clone, Copy)]
pub enum Reg {
    Ax,
    Bx,
    Cx,
    Dx,
    Si,
    Di,
    Bp,
    Sp,
    Flags,
    Es,
    Cs,
    Ss,
    Ds,
    Ip,
}

/// One virtual CPU with its memory, starting in real mode.
pub struct Machine {
    control: Control,
    registers: Registers,
    pub memory: Memory,
}

impl Machine {
    pub fn new(bytes: usize) -> Result<Machine, &'static str> {
        svm::available()?;
        let memory = Memory::new(bytes)?;
        let control = Control::new(memory.root())?;
        Ok(Machine { control, registers: Registers::default(), memory })
    }

    /// Is the guest's interrupt flag set (it may be halted and wait for an interrupt)?
    pub fn interrupt_flag(&self) -> bool {
        self.control.interrupt_flag()
    }

    pub fn wake(&mut self) {
        self.control.wake();
    }

    /// Can the guest take an interrupt now (and none waits for its next entry)?
    pub fn ready(&self) -> bool {
        self.control.ready()
    }

    /// Puts an external interrupt into the guest; false if it cannot take one now (try again later).
    pub fn inject(&mut self, vector: u8) -> bool {
        self.control.inject(vector)
    }

    /// A 16 bit register, or a segment register, of the guest.
    pub fn get(&self, reg: Reg) -> u16 {
        let r = &self.registers;
        let c = &self.control;
        match reg {
            Reg::Ax => c.accumulator(),
            Reg::Bx => r.rbx as u16,
            Reg::Cx => r.rcx as u16,
            Reg::Dx => r.rdx as u16,
            Reg::Si => r.rsi as u16,
            Reg::Di => r.rdi as u16,
            Reg::Bp => r.rbp as u16,
            Reg::Sp => c.rsp(),
            Reg::Flags => c.rflags(),
            Reg::Es => c.segment(0),
            Reg::Cs => c.segment(1),
            Reg::Ss => c.segment(2),
            Reg::Ds => c.segment(3),
            Reg::Ip => c.rip(),
        }
    }

    /// Sets a register (the upper half of a 32 bit register stays).
    pub fn set(&mut self, reg: Reg, value: u16) {
        let low = |old: u64| old & !0xFFFF | value as u64;
        let r = &mut self.registers;
        match reg {
            Reg::Ax => self.control.set_accumulator(value as u32, 2),
            Reg::Bx => r.rbx = low(r.rbx),
            Reg::Cx => r.rcx = low(r.rcx),
            Reg::Dx => r.rdx = low(r.rdx),
            Reg::Si => r.rsi = low(r.rsi),
            Reg::Di => r.rdi = low(r.rdi),
            Reg::Bp => r.rbp = low(r.rbp),
            Reg::Sp => self.control.set_rsp(value),
            Reg::Flags => self.control.set_rflags(value),
            Reg::Es => self.control.set_segment(0, value),
            Reg::Cs => self.control.set_segment(1, value),
            Reg::Ss => self.control.set_segment(2, value),
            Reg::Ds => self.control.set_segment(3, value),
            Reg::Ip => self.control.set_instruction(value as u64),
        }
    }

    /// Execution starts at `ip` in segment 0.
    pub fn set_entry(&mut self, ip: u16) {
        self.control.set_instruction(ip as u64);
    }

    pub fn run(&mut self) -> Exit {
        loop {
            match self.control.enter(&mut self.registers) {
                // CPUID and the model specific registers are the host's to answer: a 586 without extras
                Exit::Other(0x72) => self.cpuid(),
                Exit::Other(0x7C) => self.msr(),
                exit => return exit,
            }
        }
    }

    pub fn inject_forced(&mut self, vector: u8) -> bool {
        self.control.inject_forced(vector)
    }

    pub fn watch_iret(&mut self, on: bool) {
        self.control.watch_iret(on);
    }

    pub fn protected(&self) -> bool {
        self.control.protected()
    }

    // ---- protected mode (the DPMI host) ----

    pub fn descriptor(&self, index: usize) -> (u16, u16, u32, u64) {
        self.control.descriptor(index)
    }

    pub fn set_descriptor(&mut self, index: usize, selector: u16, attributes: u16, limit: u32, base: u64) {
        self.control.set_descriptor(index, selector, attributes, limit, base);
    }

    pub fn set_protected(&mut self, on: bool) {
        let cr0 = self.control.cr0();
        self.control.set_cr0(if on { cr0 | 1 } else { cr0 & !1 });
        self.control.set_cpl(0);
    }

    /// The 32 bit instruction pointer, stack pointer, flags and accumulator.
    pub fn eip(&self) -> u32 {
        self.control.rip_full() as u32
    }

    pub fn set_eip(&mut self, value: u32) {
        self.control.set_instruction(value as u64);
    }

    pub fn esp(&self) -> u32 {
        self.control.rsp_full() as u32
    }

    pub fn set_esp(&mut self, value: u32) {
        self.control.set_rsp_full(value as u64);
    }

    pub fn eflags(&self) -> u32 {
        self.control.eflags()
    }

    pub fn set_eflags(&mut self, value: u32) {
        self.control.set_eflags(value);
    }

    pub fn eax(&self) -> u32 {
        self.control.eax_full()
    }

    pub fn set_eax(&mut self, value: u32) {
        self.control.set_eax(value);
    }

    pub fn ebp(&self) -> u32 {
        self.registers.rbp as u32
    }

    pub fn ebx(&self) -> u32 {
        self.registers.rbx as u32
    }

    pub fn ecx(&self) -> u32 {
        self.registers.rcx as u32
    }

    pub fn edx(&self) -> u32 {
        self.registers.rdx as u32
    }

    pub fn esi(&self) -> u32 {
        self.registers.rsi as u32
    }

    pub fn edi(&self) -> u32 {
        self.registers.rdi as u32
    }

    pub fn set_ebx(&mut self, v: u32) {
        self.registers.rbx = v as u64;
    }

    pub fn set_ecx(&mut self, v: u32) {
        self.registers.rcx = v as u64;
    }

    pub fn set_edx(&mut self, v: u32) {
        self.registers.rdx = v as u64;
    }

    pub fn set_esi(&mut self, v: u32) {
        self.registers.rsi = v as u64;
    }

    pub fn set_edi(&mut self, v: u32) {
        self.registers.rdi = v as u64;
    }

    pub fn set_ebp(&mut self, v: u32) {
        self.registers.rbp = v as u64;
    }

    fn cpuid(&mut self) {
        let r = &mut self.registers;
        let (a, b, c, d) = match self.control.eax() {
            0 => (1, u32::from_le_bytes(*b"Genu"), u32::from_le_bytes(*b"ntel"), u32::from_le_bytes(*b"ineI")),
            1 => (0x0513, 0, 0, 1), // family 5, model 1, stepping 3; only the FPU
            _ => (0, 0, 0, 0),
        };
        self.control.set_eax(a);
        (r.rbx, r.rcx, r.rdx) = (b as u64, c as u64, d as u64);
        self.control.skip();
    }

    /// RDMSR reads zero, WRMSR is dropped.
    fn msr(&mut self) {
        self.control.set_eax(0);
        self.registers.rdx = 0;
        self.control.skip();
    }

    /// The value for the `In` that stopped the guest.
    pub fn answer(&mut self, value: u32, bytes: u8) {
        self.control.set_accumulator(value, bytes);
    }
}
