//! The guest's PCI bus, reached through ports 0xCF8 and 0xCFC: a host bridge, a virtio disk per slot after it (for a
//! machine with firmware one AHCI controller with all disks) and then the network card, if the guest has one.
//! Uses nothing of the kernel, so `derptool` tests it.

use super::ahci::{self, Ahci};
use super::guestmem::Mem;
use super::netdev::{Link, Nic};
use super::overlay::{Backing, Overlay};
use super::piix::Piix;
use super::virtio::{self, Block};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Interrupt lines of the disks, one each.
pub const LINES: [u8; 6] = [5, 9, 10, 11, 14, 15];
/// Interrupt line of the network card.
const NET_LINE: u8 = 3;
/// Ports of one device.
const SPAN: u16 = 64;
/// Where the ports of the first device are until the guest moves them.
const PORTS: u16 = 0xC000;
/// Entries of `Bus::windows`: one more than there can be devices.
pub const WINDOWS: usize = 8;
const NONE: u32 = u32::MAX;

enum Device {
    Disk(Block),
    Net(Box<Nic>),
    /// Its registers are in memory (BAR 5), not in ports.
    Sata(Box<Ahci>),
}

impl Device {
    fn read(&mut self, offset: u16, bytes: u8) -> u32 {
        match self {
            Device::Disk(d) => d.read(offset, bytes),
            Device::Net(n) => n.read(offset, bytes),
            Device::Sata(_) => 0,
        }
    }

    fn write(&mut self, offset: u16, value: u32) {
        match self {
            Device::Disk(d) => d.write(offset, value),
            Device::Net(n) => n.write(offset, value),
            Device::Sata(_) => {}
        }
    }
}

struct Slot {
    device: Device,
    command: u16,
    ports: u16,
    /// BAR 5 of the AHCI controller: where its registers lie in guest memory.
    memory: u32,
    line: u8,
    /// The interrupt line as the controller saw it last.
    raised: bool,
}

#[derive(Default)]
pub struct Bus {
    address: u32,
    slots: Vec<Slot>,
    /// Device 1 of a machine with firmware; the others follow it.
    south: Option<Piix>,
}

impl Bus {
    /// Disk `i` has the sector count `sectors[i]`; together their changes may take `limit` bytes.
    pub fn new(sectors: &[u64], limit: usize, network: bool) -> Bus {
        let count = sectors.len().min(LINES.len());
        let mut slots: Vec<Slot> = sectors[..count]
            .iter()
            .enumerate()
            .map(|(i, &sectors)| Slot {
                device: Device::Disk(Block::new(Overlay::new(i, sectors, limit / count))),
                command: 1,
                ports: PORTS + i as u16 * SPAN,
                memory: 0,
                line: LINES[i],
                raised: false,
            })
            .collect();
        if network {
            let ports = PORTS + count as u16 * SPAN;
            let device = Device::Net(Box::default());
            slots.push(Slot { device, command: 1, ports, memory: 0, line: NET_LINE, raised: false });
        }
        Bus { address: 0, slots, south: None }
    }

    /// The same devices behind the chipset functions firmware looks for.
    pub fn with_south_bridge(sectors: &[u64], limit: usize, network: bool) -> Bus {
        let mut bus = Bus::new(&[], 0, network);
        let count = sectors.len().min(LINES.len());
        if count > 0 {
            let overlays = sectors[..count].iter().enumerate().map(|(i, &s)| Overlay::new(i, s, limit / count));
            let device = Device::Sata(Box::new(Ahci::new(overlays.collect())));
            // the firmware places BAR 5 and switches the device on
            let slot = Slot { device, command: 0, ports: 0, memory: 0, line: LINES[0], raised: false };
            bus.slots.insert(0, slot);
        }
        Bus { south: Some(Piix::default()), ..bus }
    }

    /// Every device as at power on; the disks keep what was written to them.
    pub fn reset(&mut self) {
        self.address = 0;
        // as `new` numbers them: the AHCI controller has no ports and takes none of the numbers
        let (mut disks, mut ported) = (0, 0);
        for slot in &mut self.slots {
            (slot.memory, slot.raised) = (0, false);
            match &mut slot.device {
                Device::Disk(disk) => {
                    disk.write(virtio::STATUS, 0);
                    (slot.command, slot.ports, slot.line) = (1, PORTS + ported * SPAN, LINES[disks]);
                    (disks, ported) = (disks + 1, ported + 1);
                }
                Device::Net(nic) => {
                    nic.write(virtio::STATUS, 0);
                    (slot.command, slot.ports, slot.line) = (1, PORTS + ported * SPAN, NET_LINE);
                    ported += 1;
                }
                Device::Sata(sata) => {
                    sata.reset();
                    (slot.command, slot.ports, slot.line) = (0, 0, LINES[0]);
                }
            }
        }
        if let Some(south) = &mut self.south {
            *south = Piix::default();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty() && self.south.is_none()
    }

    /// The ports that lead here besides the configuration ports, for a look without the lock of the bus: where the
    /// power management ports were moved to (0: nowhere), then the first port of each device (`NONE`: none).
    pub fn windows(&self) -> [u32; WINDOWS] {
        let mut windows = [NONE; WINDOWS];
        windows[0] = self.south.as_ref().map_or(0, |s| s.power_base().into());
        let decoding = self.slots.iter().filter(|s| !matches!(s.device, Device::Sata(_)) && s.command & 1 != 0);
        for (window, slot) in windows[1..].iter_mut().zip(decoding) {
            *window = slot.ports.into();
        }
        windows
    }

    /// The device number of the first disk.
    fn first(&self) -> usize {
        1 + usize::from(self.south.is_some())
    }

    /// The device number and the interrupt line of each device.
    pub fn interrupts(&self) -> Vec<(u8, u8)> {
        self.slots.iter().enumerate().map(|(i, s)| ((i + self.first()) as u8, s.line)).collect()
    }

    /// A register (32 bits) of the configuration space the address register points at.
    fn config(&self) -> u32 {
        let a = self.address;
        // bus 0 only, and function 0 except for the south bridge
        if a >> 31 == 0 || a & 0x00FF_0000 != 0 {
            return u32::MAX;
        }
        let (device, function, register) = ((a >> 11 & 31) as usize, a >> 8 & 7, a as u8 & 0xFC);
        if let Some(south) = &self.south
            && device == 1
        {
            return south.read(function, register);
        }
        if function != 0 {
            return u32::MAX;
        }
        if device == 0 {
            return match register {
                0 => 0x1237_8086, // a host bridge
                8 => 0x0600_0000,
                _ => 0,
            };
        }
        let Some(slot) = device.checked_sub(self.first()).and_then(|i| self.slots.get(i)) else { return u32::MAX };
        if matches!(slot.device, Device::Sata(_)) {
            return match register {
                0x00 => 0x2922_8086, // an ICH9 in AHCI mode
                0x04 => u32::from(slot.command),
                0x08 => 0x0106_0102,
                0x24 => slot.memory,
                0x2C => 0x1100_1AF4,
                0x3C => 0x0100 | u32::from(slot.line),
                _ => 0,
            };
        }
        match register {
            // virtio block and network card, transitional
            0x00 if matches!(slot.device, Device::Net(_)) => 0x1000_1AF4,
            0x00 => 0x1001_1AF4,
            0x04 => u32::from(slot.command),
            // revision 0 (legacy): a network controller or mass storage
            0x08 if matches!(slot.device, Device::Net(_)) => 0x0200_0000,
            0x08 => 0x0100_0000,
            0x10 => u32::from(slot.ports) | 1,
            // subsystem: network or block device
            0x2C if matches!(slot.device, Device::Net(_)) => 0x0001_1AF4,
            0x2C => 0x0002_1AF4,
            0x3C => 0x0100 | u32::from(slot.line),
            _ => 0,
        }
    }

    fn configure(&mut self, value: u32) {
        let a = self.address;
        let device = (a >> 11 & 31) as usize;
        if a >> 31 == 0 || a & 0x00FF_0000 != 0 || device == 0 {
            return;
        }
        if let Some(south) = &mut self.south
            && device == 1
        {
            south.write(a >> 8 & 7, a as u8 & 0xFC, value);
            return;
        }
        let first = self.first();
        if a & 0x700 != 0 {
            return;
        }
        let Some(slot) = device.checked_sub(first).and_then(|i| self.slots.get_mut(i)) else { return };
        match a as u8 & 0xFC {
            0x04 => slot.command = value as u16 & 0x0407,
            0x10 if !matches!(slot.device, Device::Sata(_)) => slot.ports = value as u16 & !(SPAN - 1),
            0x24 if matches!(slot.device, Device::Sata(_)) => slot.memory = value & !(ahci::BAR_SIZE - 1),
            0x3C => slot.line = value as u8,
            _ => {}
        }
    }

    /// The device whose ports include `port`, and the register.
    fn device(&mut self, port: u16) -> Option<(&mut Device, u16)> {
        let slot = self.slots.iter_mut().find(|s| {
            !matches!(s.device, Device::Sata(_))
                && s.command & 1 != 0
                && port.checked_sub(s.ports).is_some_and(|o| o < SPAN)
        })?;
        Some((&mut slot.device, port - slot.ports))
    }

    /// The controller whose registers include the guest address `address`, and the offset in them.
    fn controller(&mut self, address: u64) -> Option<(&mut Ahci, u16)> {
        self.slots.iter_mut().find_map(|slot| {
            let at = address.checked_sub(slot.memory.into()).filter(|&at| at < u64::from(ahci::BAR_SIZE))?;
            match &mut slot.device {
                Device::Sata(sata) if slot.command & 2 != 0 && slot.memory != 0 => Some((sata.as_mut(), at as u16)),
                _ => None,
            }
        })
    }

    /// Is `address` a device register in memory?
    pub fn decodes(&mut self, address: u64) -> bool {
        self.controller(address).is_some()
    }

    /// The 32 bit register at `address` (a multiple of 4).
    pub fn memory_read(&mut self, address: u64) -> u32 {
        self.controller(address).map_or(u32::MAX, |(sata, at)| sata.read(at))
    }

    pub fn memory_write(&mut self, address: u64, value: u32, ram: Mem) {
        if let Some((sata, at)) = self.controller(address) {
            sata.write(at, value, ram);
        }
    }

    /// `IN` of `bytes` from `port`; `None` if the port is none of the bus.
    pub fn read(&mut self, port: u16, bytes: u8) -> Option<u32> {
        match port {
            0xCF8 if bytes == 4 => Some(self.address),
            0xCFC..=0xCFF => Some(self.config() >> (u32::from(port & 3) * 8)),
            _ => self.device(port).map(|(device, at)| device.read(at, bytes)),
        }
    }

    pub fn write(&mut self, port: u16, bytes: u8, value: u32) -> bool {
        match port {
            0xCF8 if bytes == 4 => self.address = value,
            0xCFC..=0xCFF => {
                let (shift, mask) = (u32::from(port & 3) * 8, u32::MAX >> (32 - u32::from(bytes.clamp(1, 4)) * 8));
                let merged = self.config() & !(mask << shift) | (value & mask) << shift;
                self.configure(merged);
            }
            _ => match self.device(port) {
                Some((device, at)) => device.write(at, value),
                None => return false,
            },
        }
        true
    }

    /// Serves the devices; calls `change(line, level)` for every interrupt line that changed.
    pub fn serve(&mut self, ram: Mem, backing: &mut dyn Backing, link: &mut dyn Link, change: impl FnMut(u8, bool)) {
        for slot in &mut self.slots {
            match &mut slot.device {
                Device::Disk(disk) => disk.serve(ram, backing),
                Device::Net(nic) => nic.serve(ram, link),
                // without bus mastering it reads and writes no memory
                Device::Sata(sata) if slot.command & 4 != 0 => sata.serve(ram, backing),
                Device::Sata(_) => {}
            }
        }
        self.lines(change);
    }

    /// Calls `change(line, level)` for every interrupt line that changed. A register access can lower one, which the
    /// controller has to see before the guest ends its interrupt.
    pub fn lines(&mut self, mut change: impl FnMut(u8, bool)) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let (line, level) = match &slot.device {
                Device::Disk(disk) => (LINES[i], disk.line()),
                Device::Net(nic) => (NET_LINE, nic.line()),
                Device::Sata(sata) => (LINES[0], sata.line() && slot.command & 0x400 == 0),
            };
            if level != slot.raised {
                slot.raised = level;
                change(line, level);
            }
        }
    }
}

/// Is `port` one of the bus, going by its `windows`?
pub fn decoded(windows: [u32; WINDOWS], port: u16) -> bool {
    let inside = |&first: &u32| u32::from(port).checked_sub(first).is_some_and(|o| o < u32::from(SPAN));
    matches!(port, 0xCF8..=0xCFF) || windows[1..].iter().any(inside)
}
