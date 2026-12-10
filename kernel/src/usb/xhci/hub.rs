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
    /// All change bits (wPortChange): each has to be cleared, or the hub keeps reporting the port
    pub changes: u16,
}

/// The port features that clear the change bits 0..=7 of wPortChange: USB 2 hubs (C_PORT_CONNECTION, _ENABLE,
/// _SUSPEND, _OVER_CURRENT, _RESET) and USB 3 hubs (C_PORT_CONNECTION, _OVER_CURRENT, _RESET, C_BH_PORT_RESET,
/// C_PORT_LINK_STATE, C_PORT_CONFIG_ERROR); 0: no such bit.
const CLEAR_USB2: [u16; 8] = [16, 17, 18, 19, 20, 0, 0, 0];
const CLEAR_USB3: [u16; 8] = [16, 0, 0, 19, 20, 29, 25, 26];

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
            changes: (status >> 16) as u16,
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

    /// Clears the change bits a port reported (`changes`), except the connection change when `keep_connection`
    /// (a plug that is handled at a later look).
    pub(super) fn clear_changes(&mut self, hub: usize, port: u16, changes: u16, keep_connection: bool) {
        let table = if self.devices[hub].speed >= 4 { CLEAR_USB3 } else { CLEAR_USB2 };
        for (bit, &feature) in table.iter().enumerate() {
            if changes & 1 << bit != 0 && feature != 0 && !(keep_connection && bit == 0) {
                let _ = self.hub_request(hub, 0x23, 1, feature, port, &mut []);
            }
        }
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
        let mut buffer = [0u8; 12];
        let kind = if speed >= 4 { 0x2A00 } else { 0x2900 };
        let got = match self.control(hub, 0x00, 9, configuration as u16, 0, &mut []) {
            Ok(_) => self.hub_request(hub, 0xA0, 6, kind, 0, &mut buffer),
            Err(e) => Err(e),
        };
        let Ok(got) = got else {
            println!("usb: hub does not answer");
            return;
        };
        // only what the hub really sent counts, and only if it is a hub descriptor of the right kind
        let Some(descriptor) = parse_descriptor(&buffer[..got.min(buffer.len())], speed >= 4) else {
            println!(
                "usb: port {}: bad hub descriptor, hub ignored",
                path(self.devices[hub].port, self.devices[hub].route)
            );
            return;
        };
        let ports = descriptor.ports;
        self.devices[hub].hub_ports = ports;
        self.devices[hub].hub_ttt = descriptor.think_time;
        self.devices[hub].hub_multi = interface.class[2] == 2;
        if self.configure(hub, &interface).is_err() {
            println!("usb: hub configuration failed");
            return;
        }
        if speed >= 4 {
            let _ = self.hub_request(hub, 0x20, 12, depth as u16, 0, &mut []); // SET_HUB_DEPTH
        }
        let power_wait = descriptor.power_ms;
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

/// What a hub descriptor says, checked.
#[derive(Debug, PartialEq)]
pub(super) struct HubDescriptor {
    /// 1..=15: a route string has a nibble per hub, so ports above 15 cannot be reached and are left out
    pub ports: u8,
    /// TT think time (USB 2 high speed hubs), 0..=3
    pub think_time: u32,
    /// How long the ports need after power is switched on, 100 ms at least and at most 510 + 100
    pub power_ms: u64,
}

/// Checks the bytes a hub sent as its descriptor (hostile input): long enough for the fields that are read, with
/// its own length field agreeing, the descriptor type of a USB 2 (0x29) or USB 3 (0x2A) hub, at least one port.
pub(super) fn parse_descriptor(bytes: &[u8], super_speed: bool) -> Option<HubDescriptor> {
    let (kind, least) = if super_speed { (0x2A, 12) } else { (0x29, 7) };
    if bytes.len() < least || (bytes[0] as usize) < least || bytes[1] != kind || bytes[2] == 0 {
        return None;
    }
    let think_time = if super_speed { 0 } else { (u16::from_le_bytes([bytes[3], bytes[4]]) >> 5 & 3) as u32 };
    Some(HubDescriptor { ports: bytes[2].min(15), think_time, power_ms: (bytes[5] as u64 * 2).max(100) })
}

/// Hostile hub descriptors: short, lying about their length, of another type, without ports, too many ports.
pub fn selftest() -> bool {
    let usb2 = [9u8, 0x29, 4, 0x40, 0, 50, 0, 0, 0xFF];
    let usb3 = [12u8, 0x2A, 4, 0x60, 0, 10, 0, 0, 0, 0, 0, 0];
    let good = parse_descriptor(&usb2, false) == Some(HubDescriptor { ports: 4, think_time: 2, power_ms: 100 })
        && parse_descriptor(&usb3, true) == Some(HubDescriptor { ports: 4, think_time: 0, power_ms: 100 })
        && parse_descriptor(&[7, 0x29, 2, 0, 0, 200, 0], false).is_some_and(|d| d.power_ms == 400);
    let mut many = usb2;
    many[2] = 255;
    let (mut zero, mut wrong, mut liar) = (usb2, usb2, usb3);
    zero[2] = 0;
    wrong[1] = 0x2A;
    liar[0] = 7;
    let refused = (0..7).all(|n| parse_descriptor(&usb2[..n], false).is_none())
        && (0..12).all(|n| parse_descriptor(&usb3[..n], true).is_none())
        && parse_descriptor(&zero, false).is_none()
        && parse_descriptor(&wrong, false).is_none()
        && parse_descriptor(&usb2, true).is_none()
        && parse_descriptor(&liar, true).is_none()
        && parse_descriptor(&[2, 0x29, 4, 0, 0, 0, 0], false).is_none();
    good && refused && parse_descriptor(&many, false).is_some_and(|d| d.ports == 15)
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
