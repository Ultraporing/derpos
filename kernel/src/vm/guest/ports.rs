//! `IN` and `OUT` of the guest: the devices of a PC that are reached through ports.

use super::{Console, Guest, acpi, pit, screen};
use alloc::string::String;

/// SCI_EN: the guest is in ACPI mode from the start.
const ACPI_MODE: u16 = 1;
const SLEEP: u16 = 1 << 13;

impl Guest {
    pub(super) fn port(&mut self, console: &mut dyn Console) -> Result<(), String> {
        let (info, next) = self.control.exit_info();
        if info & 0xC != 0 {
            return self.string_port(console);
        }
        let (port, bytes) = ((info >> 16) as u16, (info >> 4 & 7) as u8);
        if info & 1 != 0 {
            let value = self.port_in(port, bytes);
            self.control.set_accumulator(value, bytes);
        } else {
            self.port_out(port, bytes, self.control.eax(), console)?;
        }
        self.control.set_instruction(next);
        Ok(())
    }

    pub(super) fn port_in(&mut self, port: u16, bytes: u8) -> u32 {
        let now = self.now();
        let port = self.pci.power_port(port);
        match (port, bytes) {
            (0x20 | 0x21 | 0xA0 | 0xA1, 1) => self.irqs.pic.read(port).into(),
            (0x40..=0x43 | 0x61, 1) => self.pit.read(port, now).into(),
            (0x3F8..=0x3FF, 1) => self.uart.read(port).into(),
            (0x71, 1) => self.cmos().into(),
            (0x60, 1) => {
                let byte = self.keys.data();
                // the line falls with every byte, so that the next one raises it again
                self.irqs.set(1, false);
                self.irqs.set(12, false);
                byte.into()
            }
            (0x64, 1) => self.keys.status().into(),
            (0x4D0 | 0x4D1, 1) => 0, // the interrupt controllers: every line is edge triggered
            (0x511, 1) if self.firmware.is_some() => self.firmware.as_mut().map_or(0, |f| f.read()).into(),
            // status and enable: no event ever happens
            (acpi::PM1_EVENT..=0x603, _) => 0,
            (acpi::PM1_CONTROL, _) => ACPI_MODE.into(),
            (acpi::PM_TIMER, 4) => {
                let ticks = u128::from(now) * u128::from(acpi::PM_TIMER_HZ) / u128::from(pit::HZ);
                ticks as u32 & 0xFF_FFFF
            }
            _ => self.pci.read(port, bytes).unwrap_or(u32::MAX), // else nothing there
        }
    }

    /// `wide` holds the value; only its low `bytes` count.
    pub(super) fn port_out(
        &mut self,
        port: u16,
        bytes: u8,
        wide: u32,
        console: &mut dyn Console,
    ) -> Result<(), String> {
        let now = self.now();
        let value = wide as u8;
        let port = self.pci.power_port(port);
        match (port, bytes) {
            (0x20 | 0x21 | 0xA0 | 0xA1, 1) => self.irqs.pic.write(port, value),
            (0x40..=0x43 | 0x61, 1) => self.pit.write(port, value, now),
            (0x3F8..=0x3FF, 1) => {
                if let Some(sent) = self.uart.write(port, value) {
                    self.output.push(sent);
                    if sent == b'\n' || self.output.len() >= 512 {
                        self.flush(console);
                    }
                }
            }
            (0x70, 1) => self.cmos_index = value & 0x7F,
            // the keyboard controller's reset line: how Linux reboots
            (0x64, 1) if value == 0xFE => return Err("the guest rebooted".into()),
            (0x64, 1) => self.keys.control(value),
            (0x60, 1) => self.keys.write(value),
            (0x510, 2) if self.firmware.is_some() => {
                if let Some(firmware) = &mut self.firmware {
                    firmware.select(wide as u16);
                }
            }
            (0x511, 1) => {
                // the firmware says where its picture is; an insane one is not shown
                if let Some(config) = self.firmware.as_mut().and_then(|f| f.write(value)) {
                    self.screen = screen::ramfb(config, self.ram.bytes().len());
                }
            }
            // the reset control register of the chipset
            (0xCF9, 1) if value & 4 != 0 => return Err("the guest rebooted".into()),
            // sleep type 5 of \_S5; OVMF switches a PIIX4 off with type 0
            (acpi::PM1_CONTROL, _)
                if wide as u16 & SLEEP != 0
                    && (wide >> 10 & 7 == 5 || wide >> 10 & 7 == 0 && self.firmware.is_some()) =>
            {
                return Err("the guest powered off".into());
            }
            (acpi::PM1_EVENT..=0x60B, _) => {}
            _ => {
                self.pci.write(port, bytes, wide);
            }
        }
        Ok(())
    }
}
