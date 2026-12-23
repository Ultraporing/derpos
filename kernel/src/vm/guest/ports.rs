//! `IN` and `OUT` of the guest: the devices of a PC that are reached through ports. The small ones are behind one
//! short lock (`Legacy`), the PCI bus behind its own, so a processor that waits for a disk holds up no other one that
//! only talks to the timer or the serial port.

use super::vcpu::Vcpu;
use super::{Legacy, Machine, OUTPUT_MAX, acpi, pit, screen};
use alloc::string::String;

/// SCI_EN: the guest is in ACPI mode from the start.
const ACPI_MODE: u16 = 1;
const SLEEP: u16 = 1 << 13;

impl Vcpu {
    pub(super) fn port(&mut self) -> Result<(), String> {
        let (info, next) = self.control.exit_info();
        if info & 0xC != 0 {
            return self.string_port();
        }
        let (port, bytes) = ((info >> 16) as u16, (info >> 4 & 7) as u8);
        if info & 1 != 0 {
            let value = self.port_in(port, bytes);
            self.control.set_accumulator(value, bytes);
        } else {
            self.port_out(port, bytes, self.control.eax())?;
        }
        self.control.set_instruction(next);
        Ok(())
    }

    pub(super) fn port_in(&mut self, port: u16, bytes: u8) -> u32 {
        if let Some(value) = self.shared.platform_in(port, bytes) {
            return value;
        }
        let mut pci = self.shared.pci.lock();
        let moved = pci.power_port(port);
        let value = if moved != port { self.shared.platform_in(moved, bytes) } else { None };
        let value = value.or_else(|| pci.read(port, bytes)).unwrap_or(u32::MAX); // else nothing there
        self.shared.pci_lines(&mut pci);
        value
    }

    /// `wide` holds the value; only its low `bytes` count.
    pub(super) fn port_out(&mut self, port: u16, bytes: u8, wide: u32) -> Result<(), String> {
        if let Some(done) = self.shared.platform_out(port, bytes, wide) {
            return done;
        }
        let mut pci = self.shared.pci.lock();
        let moved = pci.power_port(port);
        if moved != port
            && let Some(done) = self.shared.platform_out(moved, bytes, wide)
        {
            return done;
        }
        pci.write(port, bytes, wide);
        self.shared.pci_lines(&mut pci);
        drop(pci);
        // a disk or the network card may have work now, which the boot processor does
        self.call_boot_processor();
        Ok(())
    }
}

impl Machine {
    /// `IN` from a device outside the PCI bus; `None` if the port is none of theirs.
    fn platform_in(&self, port: u16, bytes: u8) -> Option<u32> {
        if port == acpi::PM_TIMER && bytes == 4 {
            let ticks = u128::from(self.now()) * u128::from(acpi::PM_TIMER_HZ) / u128::from(pit::HZ);
            return Some(ticks as u32 & 0xFF_FFFF);
        }
        Some(match (port, bytes) {
            // status and enable: no event ever happens
            (acpi::PM1_EVENT..=0x603, _) => 0,
            (acpi::PM1_CONTROL, _) => ACPI_MODE.into(),
            (0x20 | 0x21 | 0xA0 | 0xA1, 1) => self.legacy.lock().irqs.pic.read(port).into(),
            (0x40..=0x43 | 0x61, 1) => {
                let now = self.now();
                self.legacy.lock().pit.read(port, now).into()
            }
            (0x3F8..=0x3FF, 1) => {
                let mut legacy = self.legacy.lock();
                let value = legacy.uart.read(port);
                legacy.serial_line(&self.bus);
                value.into()
            }
            (0x71, 1) => {
                let index = self.legacy.lock().cmos_index;
                Machine::cmos(index, self.memory()).into()
            }
            (0x60, 1) => {
                let mut legacy = self.legacy.lock();
                let byte = legacy.keys.data();
                // the line falls with every byte, so that the next one raises it again
                legacy.irqs.set(1, false, &self.bus);
                legacy.irqs.set(12, false, &self.bus);
                byte.into()
            }
            (0x64, 1) => self.legacy.lock().keys.status().into(),
            (0x4D0 | 0x4D1, 1) => 0, // the interrupt controllers: every line is edge triggered
            (0x511, 1) => self.legacy.lock().firmware.as_mut()?.read().into(),
            _ => return None,
        })
    }

    /// `OUT` to a device outside the PCI bus; `None` if the port is none of theirs.
    fn platform_out(&self, port: u16, bytes: u8, wide: u32) -> Option<Result<(), String>> {
        let value = wide as u8;
        let now = self.now();
        let mut legacy = self.legacy.lock();
        let Legacy { irqs, pit, uart, keys, firmware, output, flush, .. } = &mut *legacy;
        match (port, bytes) {
            (0x20 | 0x21 | 0xA0 | 0xA1, 1) => irqs.pic.write(port, value),
            (0x40..=0x43 | 0x61, 1) => pit.write(port, value, now),
            (0x3F8..=0x3FF, 1) => {
                if let Some(sent) = uart.write(port, value) {
                    // what a guest prints faster than it is shown is lost
                    if output.len() < OUTPUT_MAX {
                        output.push(sent);
                    }
                    *flush |= sent == b'\n' || output.len() >= 512;
                }
                legacy.serial_line(&self.bus);
            }
            (0x70, 1) => legacy.cmos_index = value & 0x7F,
            // the keyboard controller's reset line: how Linux reboots
            (0x64, 1) if value == 0xFE => return Some(Err("the guest rebooted".into())),
            (0x64, 1) => keys.control(value),
            (0x60, 1) => keys.write(value),
            (0x510, 2) if firmware.is_some() => {
                if let Some(firmware) = firmware {
                    firmware.select(wide as u16);
                }
            }
            (0x511, 1) => {
                // the firmware says where its picture is; an insane one is not shown
                if let Some(config) = firmware.as_mut().and_then(|f| f.write(value)) {
                    legacy.screen = screen::ramfb(config, self.memory());
                }
            }
            // the reset control register of the chipset
            (0xCF9, 1) if value & 4 != 0 => return Some(Err("the guest rebooted".into())),
            // sleep type 5 of \_S5; OVMF switches a PIIX4 off with type 0
            (acpi::PM1_CONTROL, _)
                if wide as u16 & SLEEP != 0 && (wide >> 10 & 7 == 5 || wide >> 10 & 7 == 0 && firmware.is_some()) =>
            {
                return Some(Err("the guest powered off".into()));
            }
            (acpi::PM1_EVENT..=0x60B, _) => {}
            _ => return None,
        }
        Some(Ok(()))
    }
}
