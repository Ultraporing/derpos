//! The interrupt lines of the devices, wired to the two 8259A and to the I/O APIC at once; the guest uses one of them.

use super::ioapic::IoApic;
use super::lapics::Lapics;
use super::pic::Pic;

pub struct Irqs {
    pub pic: Pic,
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
        Irqs { pic: Pic::new(), ioapic: IoApic::default(), levels: 0 }
    }

    pub fn set(&mut self, line: u8, level: bool, bus: &Lapics) {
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
        self.ioapic.set(pin(line), level, bus);
    }

    /// An edge of a line that stays low otherwise (the timer).
    pub fn pulse(&mut self, line: u8, bus: &Lapics) {
        self.pic.raise(line);
        self.ioapic.set(pin(line), true, bus);
        self.ioapic.set(pin(line), false, bus);
    }
}
