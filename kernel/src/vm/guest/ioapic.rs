//! The I/O APIC: 24 pins, each with an entry that says which vector it becomes. "Asserted" is the state of the device's
//! line, whatever polarity the guest programs. Uses nothing of the kernel, so `derptool` tests it.

use super::lapics::Lapics;

pub const BASE: u64 = 0xFEC0_0000;
const PINS: usize = 24;
const REMOTE: u64 = 1 << 14;
const LEVEL: u64 = 1 << 15;
const MASKED: u64 = 1 << 16;

pub struct IoApic {
    select: u8,
    id: u32,
    entries: [u64; PINS],
    asserted: u32,
}

impl Default for IoApic {
    fn default() -> IoApic {
        IoApic { select: 0, id: 1 << 24, entries: [MASKED; PINS], asserted: 0 }
    }
}

impl IoApic {
    fn send(&mut self, pin: usize, bus: &Lapics) {
        let entry = self.entries[pin];
        let (logical, destination) = (entry & 1 << 11 != 0, (entry >> 56) as u8);
        // fixed and lowest priority
        let mode = entry >> 8 & 7;
        if entry & MASKED != 0 || mode > 1 {
            return;
        }
        let level = entry & LEVEL != 0;
        if level && entry & REMOTE != 0 {
            return; // until the guest ends the one it has
        }
        // only an accepted interrupt is ever ended
        if bus.fixed(destination, logical, mode == 1, entry as u8, level) && level {
            self.entries[pin] |= REMOTE;
        }
    }

    /// The line of a device changes.
    pub fn set(&mut self, pin: u8, asserted: bool, bus: &Lapics) {
        let at = usize::from(pin);
        if at >= PINS {
            return;
        }
        let was = self.asserted >> at & 1 != 0;
        self.asserted = self.asserted & !(1 << at) | u32::from(asserted) << at;
        if asserted && !was {
            self.send(at, bus);
        }
    }

    /// The processor finished the level triggered `vector`: lines still asserted interrupt again.
    pub fn end(&mut self, vector: u8, bus: &Lapics) {
        for pin in 0..PINS {
            if self.entries[pin] as u8 == vector && self.entries[pin] & REMOTE != 0 {
                self.entries[pin] &= !REMOTE;
                if self.asserted >> pin & 1 != 0 {
                    self.send(pin, bus);
                }
            }
        }
    }

    /// The ID the ACPI tables name.
    pub fn set_id(&mut self, id: u8) {
        self.id = u32::from(id & 0xF) << 24;
    }

    pub fn read(&self, offset: u16) -> u32 {
        match offset {
            0x00 => self.select.into(),
            0x10 => match self.select {
                0 | 2 => self.id,
                1 => (PINS as u32 - 1) << 16 | 0x11,
                register => {
                    let at = usize::from(register.wrapping_sub(0x10));
                    let shift = 32 * (at as u32 & 1);
                    self.entries.get(at / 2).map_or(0, |e| (e >> shift) as u32)
                }
            },
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u16, value: u32, bus: &Lapics) {
        match offset {
            0x00 => self.select = value as u8,
            0x10 if self.select == 0 => self.id = value & 0x0F00_0000,
            0x10 => {
                let at = usize::from(self.select.wrapping_sub(0x10));
                let Some(entry) = self.entries.get_mut(at / 2) else { return };
                let shift = 32 * (at as u32 & 1);
                // delivery status and remote IRR are read only
                let kept = *entry & (REMOTE | 0xFFFF_FFFF << (32 - shift));
                *entry = kept | (u64::from(value) << shift) & !(REMOTE | 1 << 12);
                if *entry & LEVEL == 0 {
                    *entry &= !REMOTE;
                } else if self.asserted >> (at / 2) & 1 != 0 {
                    self.send(at / 2, bus);
                }
            }
            _ => {}
        }
    }
}
