//! Virtual machines with AMD-V and nested paging or Intel VT-x and EPT (`hv`). A guest is hostile input: it sees only its own memory,
//! every port, MSR and virtualisation instruction leaves the guest, and what it hands over is checked.

pub mod guest;
mod hv;
mod memory;
mod svm;
mod test;
mod vmx;

pub mod dos;

pub use hv::available;
pub use test::vmtest;

use guest::guestmem::Mem;
use guest::space::Space;
use hv::{Control, Reason, Registers};
use memory::Memory;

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
    /// VMMCALL (VMCALL on Intel) at `cs:ip` (the services of the host: the guest's interrupt stubs).
    Call {
        cs: u16,
        ip: u16,
    },
    /// The guest is about to execute an IRET and the host asked to see that (see `watch_iret`).
    Iret,
    /// An interrupt for the host arrived (already handled): just run again.
    Interrupted,
    /// The host cannot go on with the guest: why.
    Failed(&'static str),
    /// Anything else, by the vendor's exit code.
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
        hv::available()?;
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
            match self.control.run_raw(&mut self.registers) {
                // CPUID and the model specific registers are the host's to answer: a 586 without extras
                Reason::Cpuid => self.cpuid(),
                Reason::Msr { .. } => self.msr(),
                // the host's caches stay as they are
                Reason::CacheFlush => self.control.skip(),
                Reason::Handled => {}
                // VT-x leaves hardware task switches to the host
                Reason::TaskSwitch(switch) => {
                    let space = Space { ram: Mem::new(self.memory.ram()), rom: Mem::EMPTY };
                    if let Err(e) = hv::task::switch(&mut self.control, &mut self.registers, &space, &switch) {
                        return Exit::Failed(e);
                    }
                }
                reason => return self.exit(reason),
            }
        }
    }

    fn exit(&mut self, reason: Reason) -> Exit {
        match reason {
            Reason::HostInterrupt | Reason::Window | Reason::NmiWindow => Exit::Interrupted,
            Reason::Iret => Exit::Iret,
            Reason::Halt => Exit::Halt,
            // the caller continues after the 3 bytes of the call
            Reason::Hypercall => {
                let (cs, ip) = (self.control.segment(1), self.control.rip());
                self.control.set_instruction(u64::from(ip) + 3);
                Exit::Call { cs, ip }
            }
            Reason::Io(io) => {
                if io.string {
                    return Exit::Other(0x7B); // string and repeated forms are not served yet
                }
                self.control.set_instruction(io.next);
                if io.input {
                    return Exit::In { port: io.port, bytes: io.bytes };
                }
                let value = self.control.rax() & (u64::MAX >> (64 - 8 * u32::from(io.bytes.clamp(1, 4))));
                Exit::Out { port: io.port, value: value as u32, bytes: io.bytes }
            }
            Reason::MemoryFault { address, error, .. } => {
                // the guest touched memory that is not its RAM
                let c = &self.control;
                crate::println!(
                    "[guest memory fault at {address:#x}, error {error:#x}, eip {:#x}, cs {:x?}, cr0 {:#x}, rsp {:#x} ss {:x?}]",
                    c.rip_full(),
                    c.descriptor(1),
                    c.cr0(),
                    c.rsp_full(),
                    c.descriptor(2)
                );
                Exit::Other(0x400)
            }
            Reason::Shutdown => Exit::Other(0x7F),
            Reason::Xsetbv => Exit::Other(0x8D),
            Reason::Undefined | Reason::Cr8Write => Exit::Other(0x80),
            Reason::CacheDrop => Exit::Other(0x76),
            // `run_raw` does not come back from it
            Reason::MachineCheck => Exit::Interrupted,
            Reason::Other(code) => Exit::Other(code),
            Reason::Cpuid | Reason::Msr { .. } | Reason::CacheFlush | Reason::Handled | Reason::TaskSwitch(_) => {
                Exit::Interrupted
            }
        }
    }

    /// A stub in the guest that calls the host (VMMCALL or VMCALL) and ends with `last`.
    pub fn call_stub(&self, last: u8) -> [u8; 4] {
        let [a, b, c] = hv::call_instruction();
        [a, b, c, last]
    }

    pub fn inject_forced(&mut self, vector: u8) -> bool {
        self.control.inject_forced(vector)
    }

    pub fn sees_iret(&self) -> bool {
        self.control.sees_iret()
    }

    pub fn watch_iret(&mut self, on: bool) {
        self.control.watch_iret(on);
    }

    /// Leaves the guest as soon as it can take an interrupt (`Exit::Interrupted`); `close_window` ends that.
    pub fn want_window(&mut self) {
        self.control.want_window();
    }

    pub fn close_window(&mut self) {
        self.control.close_window();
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
        self.control.eax()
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
            // family 5, model 1, stepping 3; the FPU and what runs without the system: TSC CX8 CMOV MMX
            1 => (0x0513, 0, 0, 1 | 1 << 4 | 1 << 8 | 1 << 15 | 1 << 23),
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
