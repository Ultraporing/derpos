//! The configuration space of the south bridge a firmware expects next to the 440FX host bridge: the PIIX3 ISA bridge
//! (function 0, behind which the serial port is) and the PIIX4 power management function (3), whose ports lie at
//! 0x600 wherever its base register says. Uses nothing of the kernel.

#[derive(Default)]
pub struct Piix {
    /// Interrupt routing of the ISA bridge (kept, not used: the lines of the devices are fixed).
    routes: u32,
    /// Base of the power management ports and its enable register, as the guest wrote them.
    base: u32,
    enable: u32,
}

impl Piix {
    pub fn read(&self, function: u32, register: u8) -> u32 {
        match (function, register) {
            (0, 0x00) => 0x7000_8086,
            (0, 0x04) => 0x0007,
            (0, 0x08) => 0x0601_0000,
            (0, 0x0C) => 0x0080_0000, // more than one function
            (0, 0x60) => self.routes,
            (3, 0x00) => 0x7113_8086,
            (3, 0x04) => 0x0001,
            (3, 0x08) => 0x0680_0000,
            (3, 0x40) => self.base | 1,
            (3, 0x80) => self.enable,
            (0 | 3, _) => 0,
            _ => u32::MAX,
        }
    }

    /// Where the guest moved the power management ports to (firmware does; OVMF: to 0xB000); 0: nowhere.
    pub fn power_base(&self) -> u16 {
        if self.enable != 0 { self.base as u16 } else { 0 }
    }

    pub fn write(&mut self, function: u32, register: u8, value: u32) {
        match (function, register) {
            (0, 0x60) => self.routes = value,
            (3, 0x40) => self.base = value & 0xFFC0,
            (3, 0x80) => self.enable = value & 1,
            _ => {}
        }
    }
}

/// `port` as one of the ports at 0x600, which the ACPI tables name, if the power management ports were moved to `base`.
pub fn power_port(base: u16, port: u16) -> u16 {
    match port.checked_sub(base) {
        Some(offset @ 0..0x10) if base != 0 => 0x600 + offset,
        _ => port,
    }
}
