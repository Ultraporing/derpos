//! Hot plug on the root ports: a few times a second the ports are looked at; a device that went away gives its slot
//! back and is dropped by its class driver, a new one is set up like at start and handed to the class drivers
//! (`fresh`). Devices behind a hub are noticed only when the hub itself is plugged in: the hub's own status
//! endpoint is not read yet.
//!
//! A device is hostile: it can appear and disappear as often as it likes. A port is looked at again only after
//! a second, at most one set-up per port and look, and a removed device's memory stays until its slot is reused,
//! so a transfer that is still running never writes into freed memory.

use super::*;

const CSC: u32 = 1 << 17;

impl Controller {
    pub fn poll_ports(&mut self) {
        let now = cpu::ticks();
        if self.dead || now < self.next_look {
            return;
        }
        self.next_look = now + cpu::TIMER_HZ / 4;
        for port in 1..=self.ports.min(255) {
            let sc = self.op + 0x400 + 0x10 * (port - 1);
            let status = read32(sc);
            if status & CSC == 0 {
                continue;
            }
            if status & CCS != 0 && now < self.settle[port] {
                continue; // plugged and unplugged in quick succession: later
            }
            write32(sc, status & KEEP | CSC); // clears the change
            self.remove_port(port);
            if status & CCS != 0 {
                self.settle[port] = now + cpu::TIMER_HZ;
                self.attach(port);
            }
        }
    }

    /// Everything on a root port (the device and what hangs behind it) is gone.
    fn remove_port(&mut self, port: usize) {
        for device in 0..self.devices.len() {
            if self.devices[device].port == port && self.devices[device].slot != 0 {
                self.remove_device(device);
                self.devices[device].gone = true;
            }
        }
    }

    /// The device is gone: gives its slot back, so that no event of the old device is taken for a new one.
    pub(super) fn remove_device(&mut self, device: usize) {
        let slot = self.devices[device].slot;
        if slot == 0 {
            return;
        }
        let _ = self.command(0, DISABLE_SLOT << 10 | (slot as u32) << 24);
        self.dcbaa.write32(slot as usize * 8, 0);
        self.dcbaa.write32(slot as usize * 8 + 4, 0);
        let d = &mut self.devices[device];
        (d.slot, d.dead) = (0, true);
        if self.removed.len() < 64 {
            self.removed.push(device);
        }
    }

    /// A place for a new device: a slot's entry that nobody uses any more, else a new one if there is room.
    pub(super) fn free_entry(&self) -> Option<usize> {
        let free = self.devices.iter().position(|d| d.slot == 0 && !d.drivers.contains(&"usb-storage"));
        free.or((self.devices.len() < MAX_DEVICES).then_some(self.devices.len()))
    }
}
