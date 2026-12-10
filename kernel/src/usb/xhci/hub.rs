//! Hubs: the ports of a hub are powered, reset and read through the hub's own control requests; every device
//! behind it gets a slot of its own whose route string names the way through the hubs. Plugging and unplugging
//! behind a hub is noticed by reading the port status (`hotplug.rs`).

use super::*;

const MAX_DEPTH: u32 = 5;

/// What a port of a hub reports.
pub(super) struct PortStatus {
    pub connected: bool,
    /// the connection changed since the change was last cleared (C_PORT_CONNECTION)
    pub changed: bool,
    pub enabled: bool,
    reset: bool,
    pub speed: u32,
}

impl Controller {
    pub(super) fn hub_request(
        &mut self,
        hub: usize,
        kind: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize> {
        self.control(hub, kind, request, value, index, data)
    }

    pub(super) fn port_status(&mut self, hub: usize, port: u16) -> Result<PortStatus> {
        let mut b = [0u8; 4];
        self.hub_request(hub, 0xA3, 0, 0, port, &mut b)?;
        let status = u32::from_le_bytes(b);
        let super_speed = self.devices[hub].speed >= 4;
        Ok(PortStatus {
            connected: status & 1 != 0,
            changed: status & 1 << 16 != 0,
            enabled: status & 2 != 0,
            reset: status & 1 << 4 != 0,
            speed: match (super_speed, status >> 9 & 3) {
                (true, _) => 4,
                (_, 1) => 2,
                (_, 2) => 3,
                _ => 1,
            },
        })
    }

    /// Takes the ports of a hub that was just addressed, and the devices behind them.
    pub(super) fn probe_hub(&mut self, hub: usize) {
        let depth = nibbles(self.devices[hub].route);
        if depth >= MAX_DEPTH {
            println!("usb: hub too deep");
            return;
        }
        let Some(interface) = interfaces(&self.devices[hub].config).into_iter().find(|i| i.class[0] == 9) else {
            return;
        };
        let Some(&configuration) = self.devices[hub].config.get(5) else { return };
        let speed = self.devices[hub].speed;
        let mut descriptor = [0u8; 12];
        let kind = if speed >= 4 { 0x2A00 } else { 0x2900 };
        if self.control(hub, 0x00, 9, configuration as u16, 0, &mut []).is_err()
            || self.hub_request(hub, 0xA0, 6, kind, 0, &mut descriptor).is_err()
        {
            println!("usb: hub does not answer");
            return;
        }
        let ports = descriptor[2].min(15);
        if ports == 0 {
            return;
        }
        self.devices[hub].hub_ports = ports;
        self.devices[hub].hub_ttt = (u16::from_le_bytes([descriptor[3], descriptor[4]]) >> 5 & 3) as u32;
        self.devices[hub].hub_multi = interface.class[2] == 2;
        if self.configure(hub, &interface).is_err() {
            println!("usb: hub configuration failed");
            return;
        }
        if speed >= 4 {
            let _ = self.hub_request(hub, 0x20, 12, depth as u16, 0, &mut []); // SET_HUB_DEPTH
        }
        let power_wait = (descriptor[5] as u64 * 2).max(100);
        for port in 1..=ports as u16 {
            let _ = self.hub_request(hub, 0x23, 3, 8, port, &mut []); // PORT_POWER
        }
        delay_ms(power_wait + 100);
        for port in 1..=ports as u16 {
            self.attach_hub_port(hub, port);
        }
    }

    /// Resets a port of a hub that has something plugged in and sets the device up (and, if it is a hub, its ports).
    pub(super) fn attach_hub_port(&mut self, hub: usize, port: u16) {
        let (route, depth, speed) =
            (self.devices[hub].route, nibbles(self.devices[hub].route), self.devices[hub].speed);
        let Ok(status) = self.port_status(hub, port) else { return };
        if !status.connected {
            return;
        }
        let _ = self.hub_request(hub, 0x23, 3, 4, port, &mut []); // PORT_RESET
        let mut waited = 0;
        let mut now = self.port_status(hub, port);
        while now.as_ref().is_ok_and(|s| s.reset) && waited < 500 {
            delay_ms(10);
            waited += 10;
            now = self.port_status(hub, port);
        }
        delay_ms(20);
        for feature in [20, 16] {
            let _ = self.hub_request(hub, 0x23, 1, feature, port, &mut []); // clear reset and connection change
        }
        let Ok(status) = self.port_status(hub, port) else { return };
        if !status.enabled {
            println!("usb: hub port {port}: device does not come up");
            return;
        }
        let tt = if speed == 3 && status.speed < 3 { Some((self.devices[hub].slot, port as u8)) } else { None };
        let tt = tt.or(if status.speed < 3 { self.devices[hub].tt } else { None });
        let child = route | (port as u32) << (4 * depth);
        let root = self.devices[hub].port;
        if let Some(n) = self.setup_device(root, status.speed, child, tt) {
            if !self.devices[n].dead && self.devices[n].descriptor[4] == 9 {
                self.probe_hub(n);
            }
        }
    }
}

/// How many hubs a route string goes through.
pub(super) fn nibbles(route: u32) -> u32 {
    (32 - route.leading_zeros()).div_ceil(4)
}

/// `5` or `5.2.1`: the root port and the hub ports behind it.
pub(super) fn path(port: usize, route: u32) -> String {
    let mut text = alloc::format!("{port}");
    for level in 0..nibbles(route) {
        text += &alloc::format!(".{}", route >> (4 * level) & 15);
    }
    text
}
