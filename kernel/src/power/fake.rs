//! A made up processor for the self tests: CPUID leaves and registers as given; every access to a register it does
//! not have is counted, which the real processor would answer with a fault.

use super::hw::Hw;
use alloc::vec::Vec;

#[derive(Default)]
pub struct Fake {
    pub leaves: Vec<(u32, [u32; 4])>,
    pub msrs: Vec<(u32, u64)>,
    pub writes: Vec<(u32, u64)>,
    /// SMN registers, and the northbridge's device 0x18 function 3 (offset, value).
    pub smn: Vec<(u32, u32)>,
    pub pci: Vec<(u32, u32)>,
    smn_address: u32,
    /// Register and configuration space accesses in all, and those to registers that are not there.
    pub accesses: u32,
    pub faults: u32,
}

impl Fake {
    /// Vendor, family and model, and the CPUID leaves behind them.
    pub fn new(vendor: &[u8; 12], family: u32, model: u32, more: &[(u32, [u32; 4])]) -> Fake {
        let word = |at: usize| u32::from_le_bytes([vendor[at], vendor[at + 1], vendor[at + 2], vendor[at + 3]]);
        let base = family.min(15);
        let eax = (family - base) << 20 | (model >> 4) << 16 | base << 8 | (model & 0xF) << 4;
        let mut leaves: Vec<(u32, [u32; 4])> = more.to_vec();
        leaves.push((0, [0x16, word(0), word(8), word(4)]));
        if !more.iter().any(|l| l.0 == 1) {
            leaves.push((1, [eax, 0, 0, 0]));
        }
        leaves.push((0x8000_0000, [0x8000_001E, 0, 0, 0]));
        Fake { leaves, ..Fake::default() }
    }

    pub fn set(&mut self, msr: u32, value: u64) {
        match self.msrs.iter_mut().find(|m| m.0 == msr) {
            Some(m) => m.1 = value,
            None => self.msrs.push((msr, value)),
        }
    }

    /// The last value written to a register.
    pub fn written(&self, msr: u32) -> Option<u64> {
        self.writes.iter().rev().find(|w| w.0 == msr).map(|w| w.1)
    }
}

impl Hw for Fake {
    fn cpuid(&mut self, leaf: u32, _sub: u32) -> [u32; 4] {
        self.leaves.iter().find(|l| l.0 == leaf).map_or([0; 4], |l| l.1)
    }

    fn read(&mut self, msr: u32) -> Option<u64> {
        self.accesses += 1;
        let value = self.msrs.iter().find(|m| m.0 == msr).map(|m| m.1);
        self.faults += u32::from(value.is_none());
        value
    }

    fn write(&mut self, msr: u32, value: u64) -> bool {
        self.accesses += 1;
        let there = self.msrs.iter().any(|m| m.0 == msr);
        if there {
            self.set(msr, value);
            self.writes.push((msr, value));
        } else {
            self.faults += 1;
        }
        there
    }

    fn pci_read(&mut self, device: u32, _function: u32, register: u32) -> u32 {
        self.accesses += 1;
        match (device, register) {
            (0, 0) => 0x14D8_1022,
            (0, 0x64) => self.smn.iter().find(|r| r.0 == self.smn_address).map_or(0, |r| r.1),
            (0x18, 0) => 0x1203_1022,
            (0x18, _) => self.pci.iter().find(|r| r.0 == register).map_or(u32::MAX, |r| r.1),
            _ => u32::MAX,
        }
    }

    fn pci_write(&mut self, device: u32, _function: u32, register: u32, value: u32) {
        self.accesses += 1;
        if (device, register) == (0, 0x60) {
            self.smn_address = value;
        }
    }
}
