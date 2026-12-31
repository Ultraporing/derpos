//! The processor's registers as the power code sees them: a trait, so that the self tests run the same code on a
//! made up processor (`fake`), and the real one with every access guarded.

use crate::cpu::{self, msr};
use crate::pci::Function;

pub trait Hw {
    /// CPUID; all zeros for a leaf above the highest one.
    fn cpuid(&mut self, leaf: u32, sub: u32) -> [u32; 4];
    /// None: the processor has no such register.
    fn read(&mut self, msr: u32) -> Option<u64>;
    /// False: refused, nothing happened.
    fn write(&mut self, msr: u32, value: u64) -> bool;
    /// A dword of PCI configuration space on bus 0 (AMD's northbridge and its SMN window).
    fn pci_read(&mut self, device: u32, function: u32, register: u32) -> u32;
    fn pci_write(&mut self, device: u32, function: u32, register: u32, value: u32);

    /// A register behind AMD's System Management Network: address at 0x60, data at 0x64 of the root complex.
    fn smn(&mut self, address: u32) -> Option<u32> {
        if self.pci_read(0, 0, 0) & 0xFFFF != 0x1022 {
            return None;
        }
        self.pci_write(0, 0, 0x60, address);
        Some(self.pci_read(0, 0, 0x64)).filter(|&v| v != u32::MAX)
    }
}

pub struct Real;

impl Hw for Real {
    fn cpuid(&mut self, leaf: u32, sub: u32) -> [u32; 4] {
        let r = cpu::features::leaf(leaf, sub);
        [r.eax, r.ebx, r.ecx, r.edx]
    }

    fn read(&mut self, register: u32) -> Option<u64> {
        msr::read(register)
    }

    fn write(&mut self, register: u32, value: u64) -> bool {
        msr::write(register, value)
    }

    fn pci_read(&mut self, device: u32, function: u32, register: u32) -> u32 {
        Function::at(0, device, function).read(register)
    }

    fn pci_write(&mut self, device: u32, function: u32, register: u32, value: u32) {
        Function::at(0, device, function).write(register, value)
    }
}
