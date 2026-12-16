//! Hot plug on the root ports: a few times a second the ports are looked at; a device that went away gives its slot
//! back and is dropped by its class driver, a new one is set up like at start and handed to the class drivers
//! (`fresh`). Behind a hub the same is done once a second by reading the status of each port of each hub (the
//! hub's own status-change endpoint is not used: a control request per port is simple and bounded).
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
        if now >= self.next_hub_look {
            self.next_hub_look = now + cpu::TIMER_HZ;
            self.poll_hubs();
        }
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

    /// Looks at the ports of every hub. A change of a port: what was behind it is gone, and what is plugged in now
    /// is set up. At most two set-ups per look; a change that is not handled stays flagged for the next look.
    fn poll_hubs(&mut self) {
        let mut budget = 2;
        for hub in 0..self.devices.len() {
            let ports = self.devices[hub].hub_ports as u16;
            for port in 1..=ports {
                // the hub may have been removed while its ports were handled
                if self.devices[hub].slot == 0 || self.devices[hub].dead {
                    break;
                }
                let Ok(status) = self.port_status(hub, port) else { break };
                // every change bit is cleared, the connection change only when it is handled now
                let deferred = status.changed && status.connected && budget == 0;
                if status.changes != 0 {
                    self.clear_changes(hub, port, status.changes, deferred);
                }
                if !status.changed || deferred {
                    continue;
                }
                self.remove_below(hub, port);
                if status.connected {
                    budget -= 1;
                    self.attach_hub_port(hub, port);
                }
            }
        }
    }

    /// Everything behind port `port` of `hub` is gone: the device there and, if it is a hub, all behind it.
    fn remove_below(&mut self, hub: usize, port: u16) {
        let depth = hub::nibbles(self.devices[hub].route);
        let child = self.devices[hub].route | (port as u32) << (4 * depth);
        let mask = (1u32 << (4 * (depth + 1))) - 1;
        let root = self.devices[hub].port;
        for device in 0..self.devices.len() {
            let d = &self.devices[device];
            if d.port == root && d.slot != 0 && d.route & mask == child && hub::nibbles(d.route) > depth {
                self.remove_device(device);
                self.devices[device].gone = true;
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
        #[cfg(feature = "linux-drivers")]
        {
            self.lx_lost |= self.lx_had(device);
        }
        let d = &mut self.devices[device];
        (d.slot, d.dead) = (0, true);
        if self.removed.len() < 64 {
            self.removed.push(device);
        }
    }

    /// A place for a new device: an entry whose device is gone (disks compare `generation`), else a new one if there is room.
    pub(super) fn free_entry(&self) -> Option<usize> {
        let free = self.devices.iter().position(|d| d.slot == 0);
        free.or((self.devices.len() < MAX_DEVICES).then_some(self.devices.len()))
    }
}
