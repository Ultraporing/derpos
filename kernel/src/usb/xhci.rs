//! xHCI host controller: rings, commands, transfers, enumeration of root ports.

use super::delay_ms;
use crate::dma::Dma;
use crate::{cpu, pci, println};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

const RING_TRBS: usize = 256; // one page; the last TRB links back
const MAX_DEVICES: usize = 16;

const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const SET_DEQUEUE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;

const ISP: u32 = 1 << 2;
const IOC: u32 = 1 << 5;
const IDT: u32 = 1 << 6;

const CC_SUCCESS: u8 = 1;
const CC_STALL: u8 = 6;
const CC_SHORT: u8 = 13;

// operational registers
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const PAGESIZE: usize = 0x08;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;

// PORTSC
const CCS: u32 = 1;
const PED: u32 = 1 << 1;
const PR: u32 = 1 << 4;
const PP: u32 = 1 << 9;
const WRC: u32 = 1 << 19;
const PRC: u32 = 1 << 21;
const WPR: u32 = 1 << 31;
const CHANGES: u32 = 0x00FE_0000;
const KEEP: u32 = 0x0E00_C3E0;

#[derive(Debug, PartialEq)]
pub enum Error {
    Failed,
    Stalled,
}

pub type Result<T> = core::result::Result<T, Error>;

fn read32(at: usize) -> u32 {
    unsafe { (at as *const u32).read_volatile() }
}

fn write32(at: usize, value: u32) {
    unsafe { (at as *mut u32).write_volatile(value) }
}

fn write64(at: usize, value: u64) {
    write32(at, value as u32);
    write32(at + 4, (value >> 32) as u32);
}

fn wait(at: usize, mask: u32, want: u32, ms: u64) -> bool {
    let end = cpu::Deadline::after_ms(ms);
    while read32(at) & mask != want {
        if end.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn wait_any(at: usize, mask: u32, ms: u64) -> bool {
    let end = cpu::Deadline::after_ms(ms);
    while read32(at) & mask == 0 {
        if end.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

struct Ring {
    page: Dma,
    index: usize,
    cycle: u32,
}

impl Ring {
    fn new() -> Option<Ring> {
        let mut page = Dma::new(4096)?;
        let link = (RING_TRBS - 1) * 16;
        let base = page.addr();
        page.write32(link, base as u32);
        page.write32(link + 4, (base >> 32) as u32);
        page.write32(link + 12, LINK << 10 | 2);
        Some(Ring { page, index: 0, cycle: 1 })
    }

    /// Dequeue pointer value for the next TRB, including the cycle state.
    fn head(&self) -> u64 {
        (self.page.addr() + self.index as u64 * 16) | self.cycle as u64
    }

    /// Writes one TRB and returns its address. The cycle bit is written last.
    fn push(&mut self, parameter: u64, status: u32, control: u32) -> u64 {
        let at = self.index * 16;
        let address = self.page.addr() + at as u64;
        self.page.write32(at, parameter as u32);
        self.page.write32(at + 4, (parameter >> 32) as u32);
        self.page.write32(at + 8, status);
        fence(Ordering::SeqCst);
        self.page.write32(at + 12, control | self.cycle);
        self.index += 1;
        if self.index == RING_TRBS - 1 {
            self.page.write32(self.index * 16 + 12, LINK << 10 | 2 | self.cycle);
            self.index = 0;
            self.cycle ^= 1;
        }
        fence(Ordering::SeqCst);
        address
    }
}

#[derive(Default)]
struct Endpoint {
    ring: Option<Ring>,
    data_trb: u64,
    last_trb: u64,
    length: u32,
    residual: u32,
    busy: bool,
    submitted: bool,
    code: u8,
}

pub struct Device {
    slot: u8,
    port: usize,
    speed: u32,
    pub dead: bool,
    input: Dma,
    output: Dma,
    buffer: Dma,
    endpoints: [Endpoint; 32], // by device context index, 1 = EP0
    descriptor: [u8; 18],
    pub config: Vec<u8>,
    product: String,
    pub drivers: Vec<&'static str>,
}

/// An interface (alternate setting 0) with its endpoint descriptors.
pub struct Interface {
    pub number: u8,
    pub class: [u8; 3],
    pub endpoints: Vec<EndpointInfo>,
}

pub struct EndpointInfo {
    address: u8,
    attributes: u8,
    packet: u16,
    interval: u8,
    burst: u8,
}

impl Interface {
    /// (address, max packet) of the first endpoint of a type (2 bulk, 3 interrupt).
    pub fn endpoint(&self, kind: u8, input: bool) -> Option<(u8, u16)> {
        self.endpoints
            .iter()
            .find(|e| e.attributes & 3 == kind && (e.address >> 7 != 0) == input)
            .map(|e| (e.address, e.packet))
    }
}

pub fn interfaces(config: &[u8]) -> Vec<Interface> {
    let mut out: Vec<Interface> = Vec::new();
    let (mut at, mut active) = (0, false);
    while at + 2 <= config.len() {
        let len = config[at] as usize;
        if len < 2 || at + len > config.len() {
            break;
        }
        let d = &config[at..at + len];
        match d[1] {
            4 if len >= 9 => {
                active = d[3] == 0;
                if active {
                    out.push(Interface { number: d[2], class: [d[5], d[6], d[7]], endpoints: Vec::new() });
                }
            }
            5 if len >= 7 && active => {
                if let Some(i) = out.last_mut() {
                    let packet = u16::from_le_bytes([d[4], d[5]]);
                    i.endpoints.push(EndpointInfo {
                        address: d[2],
                        attributes: d[3],
                        packet,
                        interval: d[6],
                        burst: 0,
                    });
                }
            }
            0x30 if len >= 3 && active => {
                // SuperSpeed endpoint companion
                if let Some(e) = out.last_mut().and_then(|i| i.endpoints.last_mut()) {
                    e.burst = d[2];
                }
            }
            _ => {}
        }
        at += len;
    }
    out
}

pub struct Controller {
    function: pci::Function,
    op: usize,
    runtime: usize,
    doorbells: usize,
    context_size: usize,
    max_slots: u32,
    ports: usize,
    port_major: [u8; 256],
    dcbaa: Dma,
    command_ring: Ring,
    events: Dma,
    event_index: usize,
    event_cycle: u32,
    command_trb: u64,
    command_result: Option<(u8, u8)>,
    dead: bool,
    pub devices: Vec<Device>,
    _tables: Vec<Dma>, // event ring segment table and scratchpad pages
}

fn dci(address: u8) -> usize {
    (address & 15) as usize * 2 + (address >> 7) as usize
}

impl Controller {
    fn handle_events(&mut self) {
        let mut any = false;
        loop {
            let at = self.event_index * 16;
            let control = self.events.read32(at + 12);
            if control & 1 != self.event_cycle {
                break;
            }
            fence(Ordering::SeqCst);
            let trb = self.events.read32(at) as u64 | (self.events.read32(at + 4) as u64) << 32;
            let status = self.events.read32(at + 8);
            let (kind, slot, code) = (control >> 10 & 63, (control >> 24) as u8, (status >> 24) as u8);
            if kind == COMMAND_EVENT && trb == self.command_trb {
                self.command_result = Some((code, slot));
            } else if kind == TRANSFER_EVENT {
                if let Some(d) = self.devices.iter_mut().find(|d| d.slot == slot) {
                    let e = &mut d.endpoints[(control >> 16 & 31) as usize];
                    let ok = code == CC_SUCCESS || code == CC_SHORT;
                    if e.busy {
                        if ok && trb == e.data_trb {
                            e.residual = status & 0xFF_FFFF;
                        }
                        // a short data stage of a control transfer: status follows
                        if !ok || trb == e.last_trb {
                            e.code = code;
                            e.busy = false;
                        }
                    }
                }
            }
            any = true;
            self.event_index += 1;
            if self.event_index == RING_TRBS {
                self.event_index = 0;
                self.event_cycle ^= 1;
            }
        }
        if any {
            // bit 3 clears Event Handler Busy
            write64(self.runtime + 0x38, (self.events.addr() + self.event_index as u64 * 16) | 8);
        }
    }

    /// Runs one command; returns the slot of the completion event.
    fn command(&mut self, parameter: u64, control: u32) -> Result<u8> {
        if self.dead {
            return Err(Error::Failed);
        }
        self.command_result = None;
        self.command_trb = self.command_ring.push(parameter, 0, control);
        write32(self.doorbells, 0);
        let end = cpu::Deadline::after_ms(2000);
        loop {
            self.handle_events();
            if let Some((code, slot)) = self.command_result {
                if code != CC_SUCCESS {
                    println!("xhci: command {} failed, code {code}", control >> 10 & 63);
                    return Err(Error::Failed);
                }
                return Ok(slot);
            }
            if end.expired() {
                println!("xhci: command {} timed out, controller disabled", control >> 10 & 63);
                self.dead = true;
                return Err(Error::Failed);
            }
            core::hint::spin_loop();
        }
    }

    /// After a stall or error the endpoint is halted: reset it and skip the TRB.
    fn reset_endpoint(&mut self, device: usize, index: usize) -> Result<()> {
        let d = &mut self.devices[device];
        let ids = (index as u32) << 16 | (d.slot as u32) << 24;
        d.endpoints[index].busy = false;
        let head = d.endpoints[index].ring.as_ref().ok_or(Error::Failed)?.head();
        self.command(0, RESET_ENDPOINT << 10 | ids)?;
        self.command(head, SET_DEQUEUE << 10 | ids)?;
        Ok(())
    }

    fn wait_endpoint(&mut self, device: usize, index: usize, ms: u64) -> Result<()> {
        let end = cpu::Deadline::after_ms(ms);
        loop {
            self.handle_events();
            if !self.devices[device].endpoints[index].busy {
                return Ok(());
            }
            if self.dead || end.expired() {
                println!("usb: transfer timed out, device on port {} disabled", self.devices[device].port);
                self.devices[device].dead = true;
                return Err(Error::Failed);
            }
            core::hint::spin_loop();
        }
    }

    /// Control transfer on EP0, at most one page. Returns bytes transferred.
    pub fn control(
        &mut self,
        device: usize,
        kind: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize> {
        let d = &mut self.devices[device];
        let length = data.len();
        let input = kind & 0x80 != 0;
        if d.dead || length > 4096 {
            return Err(Error::Failed);
        }
        if !input {
            d.buffer.bytes()[..length].copy_from_slice(data);
        }
        let setup =
            kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (length as u64) << 48;
        let (buffer, slot) = (d.buffer.addr(), d.slot);
        let e = &mut d.endpoints[1];
        let ring = e.ring.as_mut().ok_or(Error::Failed)?;
        let transfer_type = if length == 0 {
            0
        } else if input {
            3
        } else {
            2
        };
        ring.push(setup, 8, SETUP << 10 | IDT | transfer_type << 16);
        e.data_trb = 0;
        if length > 0 {
            e.data_trb = ring.push(buffer, length as u32, DATA << 10 | ISP | (input as u32) << 16);
        }
        e.last_trb = ring.push(0, 0, STATUS << 10 | IOC | ((length == 0 || !input) as u32) << 16);
        e.residual = 0;
        e.busy = true;
        write32(self.doorbells + 4 * slot as usize, 1);
        self.wait_endpoint(device, 1, 3000)?;
        let e = &self.devices[device].endpoints[1];
        let (code, residual) = (e.code, e.residual as usize);
        if code != CC_SUCCESS && code != CC_SHORT {
            let _ = self.reset_endpoint(device, 1);
            return Err(if code == CC_STALL { Error::Stalled } else { Error::Failed });
        }
        let got = length - residual.min(length);
        if input {
            data[..got].copy_from_slice(&self.devices[device].buffer.bytes()[..got]);
        }
        Ok(got)
    }

    /// Queues a bulk or interrupt transfer. The buffer must not cross 64 KiB.
    pub fn submit(&mut self, device: usize, address: u8, buffer: u64, length: u32) -> Result<()> {
        let index = dci(address);
        let d = &mut self.devices[device];
        let slot = d.slot;
        let dead = d.dead;
        let e = &mut d.endpoints[index];
        if dead || e.submitted || length > 65536 {
            return Err(Error::Failed);
        }
        let ring = e.ring.as_mut().ok_or(Error::Failed)?;
        let trb = ring.push(buffer, length, NORMAL << 10 | ISP | IOC);
        (e.data_trb, e.last_trb, e.length, e.residual) = (trb, trb, length, 0);
        (e.busy, e.submitted) = (true, true);
        write32(self.doorbells + 4 * slot as usize, index as u32);
        Ok(())
    }

    /// Ok(None) while pending, Ok(Some(bytes)) when done.
    pub fn result(&mut self, device: usize, address: u8) -> Result<Option<usize>> {
        self.handle_events();
        let index = dci(address);
        let d = &mut self.devices[device];
        let dead = d.dead;
        let e = &mut d.endpoints[index];
        if !e.submitted {
            return Err(Error::Failed);
        }
        if e.busy {
            return if dead { Err(Error::Failed) } else { Ok(None) };
        }
        e.submitted = false;
        let (code, got) = (e.code, e.length - e.residual.min(e.length));
        if code != CC_SUCCESS && code != CC_SHORT {
            self.reset_endpoint(device, index)?;
            // CLEAR_FEATURE(ENDPOINT_HALT)
            self.control(device, 0x02, 1, 0, address as u16, &mut [])?;
            return Err(if code == CC_STALL { Error::Stalled } else { Error::Failed });
        }
        Ok(Some(got as usize))
    }

    pub fn transfer(&mut self, device: usize, address: u8, buffer: u64, length: u32, ms: u64) -> Result<usize> {
        self.submit(device, address, buffer, length)?;
        self.wait_endpoint(device, dci(address), ms)?;
        self.result(device, address)?.ok_or(Error::Failed)
    }

    /// Writes 32-bit word `word` of input context number `context`.
    fn set(&mut self, device: usize, context: usize, word: usize, value: u32) {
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
            if endpoint.ring.is_none() {
                endpoint.ring = Some(Ring::new().ok_or(Error::Failed)?);
            }
            let head = endpoint.ring.as_ref().ok_or(Error::Failed)?.head();
            let context = index + 1;
            let direction = if info.address >> 7 != 0 { 4 } else { 0 };
            self.set(device, context, 0, interval << 16);
            self.set(device, context, 1, 3 << 1 | (kind + direction) << 3 | burst << 8 | mps << 16);
            self.set(device, context, 2, head as u32);
            self.set(device, context, 3, (head >> 32) as u32);
            self.set(device, context, 4, if kind == 3 { 8 | (mps * (burst + 1)) << 16 } else { 1024 });
            add |= 1 << index;
            max_dci = max_dci.max(index);
        }
        self.set(device, 0, 1, add);
        // copy the slot context, with the new context count
        for word in 0..4 {
            let mut value = self.devices[device].output.read32(word * 4);
            if word == 0 {
                value = value & !(31 << 27) | (max_dci as u32) << 27;
            }
            if word == 3 {
                value = 0;
            }
            self.set(device, 1, word, value);
        }
        let (input, slot) = (self.devices[device].input.addr(), self.devices[device].slot);
        self.command(input, CONFIGURE_ENDPOINT << 10 | (slot as u32) << 24)?;
        // SET_CONFIGURATION only once: it would reset endpoints already in use
        if current <= 1 {
            let value = *self.devices[device].config.get(5).ok_or(Error::Failed)?;
            self.control(device, 0x00, 9, value as u16, 0, &mut [])?;
        }
        Ok(())
    }

    /// Addresses the device on a freshly reset port and reads its descriptors.
    fn setup_device(&mut self, port: usize, speed: u32) {
        if self.devices.len() >= MAX_DEVICES {
            return;
        }
        let Ok(slot) = self.command(0, ENABLE_SLOT << 10) else { return };
        if slot == 0 || slot as u32 > self.max_slots {
            return;
        }
        let (Some(input), Some(output), Some(buffer), Some(ring)) =
            (Dma::new(4096), Dma::new(4096), Dma::new(4096), Ring::new())
        else {
            return;
        };
        let mut endpoints: [Endpoint; 32] = Default::default();
        let head = ring.head();
        endpoints[1].ring = Some(ring);
        self.dcbaa.write32(slot as usize * 8, output.addr() as u32);
        self.dcbaa.write32(slot as usize * 8 + 4, (output.addr() >> 32) as u32);
        let n = self.devices.len();
        self.devices.push(Device {
            slot,
            port,
            speed,
            dead: false,
            input,
            output,
            buffer,
            endpoints,
            descriptor: [0; 18],
            config: Vec::new(),
            product: String::new(),
            drivers: Vec::new(),
        });
        if self.enumerate(n, head).is_err() {
            println!("usb: port {port}: enumeration failed");
            self.devices[n].dead = true;
        }
    }

    fn enumerate(&mut self, device: usize, head: u64) -> Result<()> {
        let (slot, port, speed) = {
            let d = &self.devices[device];
            (d.slot as u32, d.port as u32, d.speed)
        };
        // default EP0 packet size by speed: 1 full, 2 low, 3 high, 4+ super
        let mut mps = match speed {
            4.. => 512,
            3 => 64,
            _ => 8,
        };
        self.set(device, 0, 1, 3); // slot and EP0
        self.set(device, 1, 0, 1 << 27 | speed << 20);
        self.set(device, 1, 1, port << 16);
        self.set(device, 2, 1, 3 << 1 | 4 << 3 | mps << 16);
        self.set(device, 2, 2, head as u32);
        self.set(device, 2, 3, (head >> 32) as u32);
        self.set(device, 2, 4, 8);
        let input = self.devices[device].input.addr();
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

    fn id(&self, device: usize, at: usize) -> u16 {
        let d = &self.devices[device].descriptor;
        u16::from_le_bytes([d[at], d[at + 1]])
    }

    /// Boot message for a device, after the class drivers have seen it.
    pub fn describe_new(&self, device: usize) {
        let d = &self.devices[device];
        if d.descriptor[4] == 9 {
            println!("usb: port {}: hub found, hubs are not supported", d.port);
            return;
        }
        println!(
            "usb: port {}: {:x}:{:x} {}{}{}",
            d.port,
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
            let mut class = d.descriptor[4];
            if class == 0 {
                class = interfaces(&d.config).first().map_or(0, |i| i.class[0]);
            }
            let speed =
                ["?   ", "12M ", "1.5M", "480M", "5G  ", "10G "].get(d.speed as usize).copied().unwrap_or("?   ");
            let state = if d.dead {
                "error"
            } else if class == 9 {
                "hub: not supported"
            } else {
                d.drivers.first().copied().unwrap_or("no driver")
            };
            let product = if d.product.is_empty() { "-" } else { &d.product };
            println!(
                "  port {}  {speed}  {:x}:{:x}  class {class:x}  {product}  [{state}]",
                d.port,
                self.id(n, 8),
                self.id(n, 10)
            );
        }
    }

    fn attach(&mut self, port: usize) {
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
        self.setup_device(port, read32(sc) >> 10 & 15);
    }
}

/// BIOS handover and the USB major version of each port.
fn extended_capabilities(cap: usize, hcc1: u32, port_major: &mut [u8; 256]) {
    let mut offset = (hcc1 >> 16) as usize * 4;
    for _ in 0..64 {
        if offset == 0 {
            break;
        }
        let v = read32(cap + offset);
        if v & 0xFF == 1 {
            write32(cap + offset, v | 1 << 24); // OS owned semaphore
            if !wait(cap + offset, 1 << 16, 0, 1000) {
                println!("xhci: BIOS does not release the controller, taking it");
                write32(cap + offset, read32(cap + offset) & !(1 << 16) | 1 << 24);
            }
            // SMIs off, status bits cleared
            write32(cap + offset + 4, read32(cap + offset + 4) & !0xE011 | 0xE000_0000);
        } else if v & 0xFF == 2 {
            let ports = read32(cap + offset + 8);
            let (first, count) = ((ports & 0xFF) as usize, (ports >> 8 & 0xFF) as usize);
            for p in first..(first + count).min(256) {
                port_major[p] = (v >> 24) as u8;
            }
        }
        let next = (v >> 8 & 0xFF) as usize;
        offset = if next != 0 { offset + next * 4 } else { 0 };
    }
}

pub fn start(function: pci::Function) -> Option<Controller> {
    let bar = function.read(0x10);
    let mut base = (bar & !0xF) as u64;
    if bar & 6 == 4 {
        base |= (function.read(0x14) as u64) << 32;
    }
    if base == 0 {
        return None;
    }
    function.write(4, function.read(4) & 0xFFFF | 6);
    // Intel 7/8/9 series: route the shared ports from EHCI to xHCI
    let id = function.read(0);
    if id & 0xFFFF == 0x8086 && [0x1E31, 0x8C31, 0x9C31, 0x8CB1, 0x9CB1].contains(&(id >> 16)) {
        function.write(0xD8, function.read(0xDC));
        function.write(0xD0, function.read(0xD4));
    }

    let cap = base as usize;
    let (hcs1, hcs2, hcc1) = (read32(cap + 4), read32(cap + 8), read32(cap + 0x10));
    let op = cap + (read32(cap) & 0xFF) as usize;
    let max_slots = hcs1 & 0xFF;
    let ports = (hcs1 >> 24) as usize;
    let mut port_major = [0; 256];
    extended_capabilities(cap, hcc1, &mut port_major);

    write32(op + USBCMD, read32(op + USBCMD) & !1);
    if !wait(op + USBSTS, 1, 1, 100) {
        println!("xhci: controller does not halt");
    }
    write32(op + USBCMD, 2);
    delay_ms(2);
    if !wait(op + USBCMD, 2, 0, 1000) || !wait(op + USBSTS, 1 << 11, 0, 1000) {
        println!("xhci: reset failed");
        return None;
    }
    if read32(op + PAGESIZE) & 1 == 0 {
        println!("xhci: 4 KiB pages not supported");
        return None;
    }

    let mut dcbaa = Dma::new(4096)?;
    // Controllers without 64-bit addressing: the heap hands out low memory
    // first, so a page above 4 GiB here means DMA would not work.
    if hcc1 & 1 == 0 && dcbaa.addr() >> 32 != 0 {
        println!("xhci: controller cannot address this memory");
        return None;
    }
    let mut table = Dma::new(4096)?;
    let events = Dma::new(4096)?;
    let command_ring = Ring::new()?;
    let mut tables = Vec::new();
    let scratch = ((hcs2 >> 27 & 0x1F) | (hcs2 >> 16 & 0x3E0)) as usize;
    if scratch > 0 {
        let mut array = Dma::new((scratch * 8).next_multiple_of(4096))?;
        for i in 0..scratch {
            let page = Dma::new(4096)?;
            array.write32(i * 8, page.addr() as u32);
            array.write32(i * 8 + 4, (page.addr() >> 32) as u32);
            tables.push(page);
        }
        dcbaa.write32(0, array.addr() as u32);
        dcbaa.write32(4, (array.addr() >> 32) as u32);
        tables.push(array);
    }
    table.write32(0, events.addr() as u32);
    table.write32(4, (events.addr() >> 32) as u32);
    table.write32(8, RING_TRBS as u32);

    let runtime = cap + (read32(cap + 0x18) & !0x1F) as usize;
    write32(op + CONFIG, read32(op + CONFIG) & !0xFF | max_slots);
    write64(op + DCBAAP, dcbaa.addr());
    write64(op + CRCR, command_ring.head());
    write32(runtime + 0x28, 1); // event ring segment table size
    write64(runtime + 0x38, events.addr());
    write64(runtime + 0x30, table.addr());
    tables.push(table);
    write32(op + USBCMD, 1); // run; interrupts stay off

    let mut controller = Controller {
        function,
        op,
        runtime,
        doorbells: cap + (read32(cap + 0x14) & !3) as usize,
        context_size: if hcc1 & 4 != 0 { 64 } else { 32 },
        max_slots,
        ports,
        port_major,
        dcbaa,
        command_ring,
        events,
        event_index: 0,
        event_cycle: 1,
        command_trb: 0,
        command_result: None,
        dead: false,
        devices: Vec::new(),
        _tables: tables,
    };
    if !wait(op + USBSTS, 1, 0, 1000) {
        println!("xhci: controller does not start");
        core::mem::forget(controller); // it may still access its memory
        return None;
    }
    for p in 1..=ports {
        let sc = op + 0x400 + 0x10 * (p - 1);
        if read32(sc) & PP == 0 {
            write32(sc, read32(sc) & KEEP | PP);
        }
    }
    delay_ms(300); // power good, connect debounce, link training
    for p in 1..=ports.min(255) {
        controller.attach(p);
    }
    Some(controller)
}
