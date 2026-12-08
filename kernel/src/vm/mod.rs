//! Virtual machines with AMD-V (SVM) and nested paging. A guest is hostile input: it sees only its own memory,
//! every port, MSR and virtualisation instruction leaves the guest, and what it hands over is checked.

mod memory;
mod svm;
mod test;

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
    /// An interrupt for the host arrived (already handled): just run again.
    Interrupted,
    /// Anything else, by its SVM exit code.
    Other(u64),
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

    /// Execution starts at `ip` in segment 0.
    pub fn set_entry(&mut self, ip: u16) {
        self.control.set_instruction(ip as u64);
    }

    pub fn run(&mut self) -> Exit {
        self.control.enter(&mut self.registers)
    }

    /// The value for the `In` that stopped the guest.
    pub fn answer(&mut self, value: u32, bytes: u8) {
        self.control.set_accumulator(value, bytes);
    }
}
