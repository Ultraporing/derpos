//! The interrupt lines of the devices, wired to the two 8259A and to the I/O APIC at once; the guest uses one of them.

use super::apic::Apic;
use super::ioapic::IoApic;
use super::pic::Pic;

pub struct Irqs {
    pub pic: Pic,
    pub apic: Apic,
    pub ioapic: IoApic,
    /// The lines as they are.
    levels: u16,
}

/// The timer is on pin 2 of the I/O APIC, as every PC has it (the ACPI tables say so).
fn pin(line: u8) -> u8 {
    if line == 0 { 2 } else { line }
}

impl Irqs {
    pub fn new() -> Irqs {
        Irqs { pic: Pic::new(), apic: Apic::default(), ioapic: IoApic::default(), levels: 0 }
    }

    pub fn set(&mut self, line: u8, level: bool) {
        let bit = 1u16 << (line & 15);
        if (self.levels & bit != 0) == level {
            return;
        }
        self.levels ^= bit;
        if level {
            self.pic.raise(line);
        } else {
            self.pic.lower(line);
        }
        self.ioapic.set(pin(line), level, &mut self.apic);
    }

    /// An edge of a line that stays low otherwise (the timer).
    pub fn pulse(&mut self, line: u8) {
        self.pic.raise(line);
        self.ioapic.set(pin(line), true, &mut self.apic);
        self.ioapic.set(pin(line), false, &mut self.apic);
    }

    /// Is there an interrupt the processor may take now?
    pub fn pending(&self) -> bool {
        self.apic.external() && self.pic.pending() || self.apic.pending().is_some()
    }

    /// The processor takes it: its vector.
    pub fn take(&mut self) -> Option<u8> {
        if self.apic.external() && self.pic.pending() { self.pic.take() } else { self.apic.accept() }
    }
}
