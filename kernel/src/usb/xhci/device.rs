//! Device setup: configure, address, enumerate, attach and report.

use super::*;

impl Controller {
    /// Writes 32-bit word `word` of input context number `context`.
    pub(super) fn set(&mut self, device: usize, context: usize, word: usize, value: u32) {
        let at = context * self.context_size + word * 4;
        self.devices[device].input.write32(at, value);
    }

    /// Configures the endpoints of an interface and then the device itself. May
    /// be called again for another interface of a composite device.
    pub fn configure(&mut self, device: usize, interface: &Interface) -> Result<()> {
        let speed = self.devices[device].speed;
        self.devices[device].input.bytes().fill(0);
        // context entries so far: above 1 once an interface has been configured
        let current = (self.devices[device].output.read32(0) >> 27) as usize;
        let (mut add, mut max_dci) = (1u32, current.max(1));
        // installed once the controller has taken them; until then it may still use the old ones
        let mut streams = Vec::new();
        for info in &interface.endpoints {
            let (kind, index) = ((info.attributes & 3) as u32, dci(info.address));
            if info.address & 15 == 0 || kind < 2 {
                continue;
            }
            let mps = (info.packet & 0x7FF) as u32;
            let burst = match speed {
                4.. => info.burst as u32,
                3 if kind == 3 => (info.packet >> 11 & 3) as u32,
                _ => 0,
            };
            let interval = match (kind, speed) {
                (3, 3..) => (info.interval as u32).saturating_sub(1).min(15),
                (3, _) => {
                    // frames (ms) to 125 us * 2^interval
                    let frames = (info.interval as u32).max(1);
                    let mut i = 3;
                    while i < 10 && 1 << (i + 1) <= frames * 8 {
                        i += 1;
                    }
                    i
                }
                _ => 0,
            };
            let endpoint = &mut self.devices[device].endpoints[index];
            let log = if kind == 2 && speed >= 4 { info.use_streams.min(self.max_psa) } else { 0 };
            let (head, state) = if log >= 2 {
                let s = streams::Streams::new(log).ok_or(Error::Failed)?;
                let head = s.array.phys();
                streams.push((index, Some(s)));
                (head, (log as u32 - 1) << 10 | 1 << 15) // MaxPStreams, linear stream array
            } else {
                if endpoint.ring.is_none() {
                    endpoint.ring = Some(Ring::new().ok_or(Error::Failed)?);
                }
                streams.push((index, None));
                (endpoint.ring.as_ref().ok_or(Error::Failed)?.head(), 0)
            };
            let context = index + 1;
            let direction = if info.address >> 7 != 0 { 4 } else { 0 };
            self.set(device, context, 0, interval << 16 | state);
            self.set(device, context, 1, 3 << 1 | (kind + direction) << 3 | burst << 8 | mps << 16);
            self.set(device, context, 2, head as u32);
            self.set(device, context, 3, (head >> 32) as u32);
            self.set(device, context, 4, if kind == 3 { 8 | (mps * (burst + 1)) << 16 } else { 1024 });
            add |= 1 << index;
            max_dci = max_dci.max(index);
        }
        // an endpoint that is configured already (a Linux driver selects an interface again) is dropped and added:
        // adding alone is an error to real controllers. Its old transfers are over with that.
        let mut drop = 0u32;
        for index in (2..32).filter(|i| add & 1 << i != 0) {
            if self.devices[device].output.read32(index * self.context_size) & 7 != 0 {
                drop |= 1 << index;
                let e = &mut self.devices[device].endpoints[index];
                (e.busy, e.submitted) = (false, false);
            }
        }
        self.set(device, 0, 0, drop);
        self.set(device, 0, 1, add);
        // copy the slot context, with the new context count
        for word in 0..4 {
            let mut value = self.devices[device].output.read32(word * 4);
            if word == 0 {
                value = value & !(31 << 27) | (max_dci as u32) << 27;
            }
            if word == 0 && self.devices[device].hub_ports > 0 {
                value |= 1 << 26 | (self.devices[device].hub_multi as u32) << 25;
            }
            if word == 1 && self.devices[device].hub_ports > 0 {
                value = value & 0x00FF_FFFF | (self.devices[device].hub_ports as u32) << 24;
            }
            if word == 2 && self.devices[device].hub_ports > 0 {
                value |= self.devices[device].hub_ttt << 16;
            }
            if word == 3 {
                value = 0;
            }
            self.set(device, 1, word, value);
        }
        let (input, slot) = (self.devices[device].input.phys(), self.devices[device].slot);
        self.command(input, CONFIGURE_ENDPOINT << 10 | (slot as u32) << 24)?;
        for (index, s) in streams {
            self.devices[device].endpoints[index].streams = s;
        }
        // SET_CONFIGURATION only once: it would reset endpoints already in use
        if current <= 1 {
            let value = *self.devices[device].config.get(5).ok_or(Error::Failed)?;
            self.control(device, 0x00, 9, value as u16, 0, &mut [])?;
        }
        Ok(())
    }

    /// Addresses the device on a freshly reset port and reads its descriptors.
    pub(super) fn setup_device(&mut self, port: usize, speed: u32, route: u32, tt: Option<(u8, u8)>) -> Option<usize> {
        let entry = self.free_entry()?;
        let slot = self.command(0, ENABLE_SLOT << 10).ok()?;
        if slot == 0 || slot as u32 > self.max_slots {
            return None;
        }
        let (Some(input), Some(output), Some(buffer), Some(ring)) =
            (Dma::new(4096), Dma::new(4096), Dma::new(4096), Ring::new())
        else {
            // the slot this command gave, not another one (CVE-2026-142988 in Linux)
            let _ = self.command(0, DISABLE_SLOT << 10 | (slot as u32) << 24);
            return None;
        };
        let mut endpoints: [Endpoint; 32] = Default::default();
        let head = ring.head();
        endpoints[1].ring = Some(ring);
        self.dcbaa.write32(slot as usize * 8, output.phys() as u32);
        self.dcbaa.write32(slot as usize * 8 + 4, (output.phys() >> 32) as u32);
        let device = Device {
            slot,
            port,
            route,
            tt,
            hub_ports: 0,
            hub_ttt: 0,
            hub_multi: false,
            speed,
            dead: false,
            generation: self.devices.get(entry).map_or(1, |d| d.generation.wrapping_add(1)),
            gone: false,
            last_out: 0,
            out_step: 0,
            input,
            output,
            buffer,
            endpoints,
            descriptor: [0; 18],
            config: Vec::new(),
            product: String::new(),
            drivers: Vec::new(),
            lx: false,
        };
        let n = if entry < self.devices.len() {
            self.devices[entry] = device;
            entry
        } else {
            self.devices.push(device);
            self.devices.len() - 1
        };
        if !self.fresh.contains(&n) {
            self.fresh.push(n); // an entry can be used twice between two looks
        }
        if self.enumerate(n, head).is_err() {
            println!("usb: port {}: enumeration failed", hub::path(port, route));
            self.devices[n].dead = true;
            // give the slot back: a device that fails again and again must not use them all up
            self.remove_device(n);
            self.devices[n].dead = true;
        }
        Some(n)
    }

    pub(super) fn enumerate(&mut self, device: usize, head: u64) -> Result<()> {
        let (slot, port, speed, route, tt) = {
            let d = &self.devices[device];
            (d.slot as u32, d.port as u32, d.speed, d.route, d.tt)
        };
        // default EP0 packet size by speed: 1 full, 2 low, 3 high, 4+ super
        let mut mps = match speed {
            4.. => 512,
            3 => 64,
            _ => 8,
        };
        self.set(device, 0, 1, 3); // slot and EP0
        self.set(device, 1, 0, 1 << 27 | speed << 20 | route);
        if let Some((hub, hub_port)) = tt {
            self.set(device, 1, 2, hub as u32 | (hub_port as u32) << 8);
        }
        self.set(device, 1, 1, port << 16);
        self.set(device, 2, 1, 3 << 1 | 4 << 3 | mps << 16);
        self.set(device, 2, 2, head as u32);
        self.set(device, 2, 3, (head >> 32) as u32);
        self.set(device, 2, 4, 8);
        let input = self.devices[device].input.phys();
        self.command(input, ADDRESS_DEVICE << 10 | slot << 24)?;
        delay_ms(2);

        let mut descriptor = [0u8; 18];
        if self.control(device, 0x80, 6, 0x100, 0, &mut descriptor[..8])? < 8 {
            return Err(Error::Failed);
        }
        if speed < 4 && descriptor[7] != 0 && descriptor[7] as u32 != mps {
            mps = descriptor[7] as u32;
            self.set(device, 2, 1, 3 << 1 | 4 << 3 | mps << 16);
            self.set(device, 0, 0, 0);
            self.set(device, 0, 1, 2); // EP0 only
            self.command(input, EVALUATE_CONTEXT << 10 | slot << 24)?;
        }
        if self.control(device, 0x80, 6, 0x100, 0, &mut descriptor)? < 18 {
            return Err(Error::Failed);
        }
        self.devices[device].descriptor = descriptor;
        let mut start = [0u8; 9];
        if self.control(device, 0x80, 6, 0x200, 0, &mut start)? < 9 {
            return Err(Error::Failed);
        }
        let total = (u16::from_le_bytes([start[2], start[3]]) as usize).clamp(9, 4096);
        let mut config = alloc::vec![0u8; total];
        let got = self.control(device, 0x80, 6, 0x200, 0, &mut config)?;
        config.truncate(got);
        self.devices[device].config = config;
        if descriptor[15] != 0 {
            let mut s = [0u8; 255];
            if let Ok(n) = self.control(device, 0x80, 6, 0x300 | descriptor[15] as u16, 0x0409, &mut s) {
                let n = n.min(s[0] as usize);
                if n >= 4 && s[1] == 3 {
                    let units = s[2..n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
                    self.devices[device].product = char::decode_utf16(units)
                        .take(47)
                        .map(|c| c.ok().filter(|c| !c.is_control()).unwrap_or('\u{FFFD}'))
                        .collect();
                }
            }
        }
        Ok(())
    }

    pub(super) fn id(&self, device: usize, at: usize) -> u16 {
        let d = &self.devices[device].descriptor;
        u16::from_le_bytes([d[at], d[at + 1]])
    }

    /// Boot message for a device, after the class drivers have seen it.
    pub fn describe_new(&self, device: usize) {
        let d = &self.devices[device];
        if d.descriptor[4] == 9 {
            println!("usb: port {}: hub with {} ports", hub::path(d.port, d.route), d.hub_ports);
            return;
        }
        println!(
            "usb: port {}: {:x}:{:x} {}{}{}",
            hub::path(d.port, d.route),
            self.id(device, 8),
            self.id(device, 10),
            d.product,
            if d.drivers.is_empty() { "" } else { " -> " },
            d.drivers.first().unwrap_or(&"")
        );
    }

    pub fn list(&self) {
        let (bus, slot, function) = self.function.location();
        println!(
            "xHCI at PCI {bus}:{slot}.{function}, {} ports{}",
            self.ports,
            if self.dead { " (failed)" } else { "" }
        );
        for (n, d) in self.devices.iter().enumerate() {
            if d.gone {
                continue;
            }
            let mut class = d.descriptor[4];
            if class == 0 {
                class = interfaces(&d.config).first().map_or(0, |i| i.class[0]);
            }
            let speed =
                ["?   ", "12M ", "1.5M", "480M", "5G  ", "10G "].get(d.speed as usize).copied().unwrap_or("?   ");
            let state = if d.dead {
                "error"
            } else if class == 9 {
                "hub"
            } else {
                d.drivers.first().copied().unwrap_or("no driver")
            };
            let product = if d.product.is_empty() { "-" } else { &d.product };
            println!(
                "  port {}  {speed}  {:x}:{:x}  class {class:x}  {product}  [{state}]",
                hub::path(d.port, d.route),
                self.id(n, 8),
                self.id(n, 10)
            );
        }
    }

    pub(super) fn attach(&mut self, port: usize) {
        let sc = self.op + 0x400 + 0x10 * (port - 1);
        if read32(sc) & CCS == 0 {
            return;
        }
        if self.port_major[port] >= 3 {
            // USB 3 links train by themselves; warm reset if not
            if !wait_any(sc, PED, 500) {
                write32(sc, read32(sc) & KEEP | WPR);
                wait_any(sc, WRC | PRC, 500);
                wait_any(sc, PED, 500);
            }
        } else {
            write32(sc, read32(sc) & KEEP | PR);
            wait_any(sc, PRC, 500);
            delay_ms(20);
        }
        write32(sc, read32(sc) & KEEP | CHANGES);
        if read32(sc) & PED == 0 {
            println!("usb: port {port}: device does not come up");
            return;
        }
        if let Some(n) = self.setup_device(port, read32(sc) >> 10 & 15, 0, None) {
            if !self.devices[n].dead && self.devices[n].descriptor[4] == 9 {
                self.probe_hub(n);
            }
        }
    }
}
