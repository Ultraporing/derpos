//! USB Ethernet adapters of the CDC ECM class (the standard one; many adapters offer it in one of their
//! configurations). The data interface has its two bulk endpoints in alternate setting 1; a frame is one bulk transfer
//! without a header, ended by a short packet (one more byte when the frame is a multiple of the packet size). The MAC
//! address is in a string descriptor, as 12 hex digits. The notification endpoint (link changes) is not used: the link
//! counts as up while the device is there.
//!
//! Locks: the network takes its own lock first, then the USB lock (`Card` is only used from the network).

use super::xhci::{self, Controller};
use super::{USB, delay_ms};
use crate::dma::Dma;
use crate::println;
use alloc::vec::Vec;

/// A frame is at most 1514 bytes; the buffers hold more.
const BUFFER: usize = 2048;

pub struct Card {
    controller: usize,
    device: usize,
    /// `Device::generation` of the entry: another number means another device sits there.
    generation: u32,
    input: u8,
    output: u8,
    packet: usize,
    pub mac: [u8; 6],
    rx: Dma,
    tx: Dma,
    /// A receive transfer is queued.
    queued: bool,
}

/// The index of the string with the MAC address, from the Ethernet functional descriptor of an ECM interface.
fn mac_string(config: &[u8]) -> Option<(u8, u8)> {
    let (mut at, mut control) = (0, None);
    while at + 2 <= config.len() {
        let len = config[at] as usize;
        if len < 2 || at + len > config.len() {
            break;
        }
        let d = &config[at..at + len];
        match d[1] {
            // interface: class 2 (communications), subclass 6 (Ethernet networking)
            4 if len >= 9 => control = (d[5] == 2 && d[6] == 6).then_some(d[2]),
            // class specific interface descriptor, subtype 0x0F: Ethernet networking
            0x24 if len >= 13 && d[2] == 0x0F => return control.map(|number| (number, d[3])),
            _ => {}
        }
        at += len;
    }
    None
}

/// The six bytes of a MAC address written as 12 hex digits in UTF-16.
fn parse_mac(descriptor: &[u8]) -> Option<[u8; 6]> {
    let digits: Vec<u8> = descriptor
        .get(2..)?
        .chunks_exact(2)
        .take(12)
        .map(|c| char::from(c[0]).to_digit(16).filter(|_| c[1] == 0).map(|d| d as u8))
        .collect::<Option<_>>()?;
    if digits.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (byte, pair) in mac.iter_mut().zip(digits.chunks(2)) {
        *byte = pair[0] << 4 | pair[1];
    }
    // not zero, and not a group address
    (mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}

/// Is there an ECM interface with its data interface in this configuration?
fn has_ecm(config: &[u8]) -> bool {
    mac_string(config).is_some() && xhci::interfaces_with_alt(config, 1).iter().any(|i| i.class[0] == 0x0A)
}

/// An adapter that offers CDC ECM in another configuration than the first (QEMU's usb-net and many adapters have
/// RNDIS or a vendor protocol first): switches to it and returns its descriptor. Only devices whose first
/// interface is a communications or vendor one are looked at.
fn other_configuration(c: &mut Controller, device: usize) -> Option<Vec<u8>> {
    let first = xhci::interfaces(&c.devices[device].config).first().map_or(0, |i| i.class[0]);
    if !matches!(first, 0x02 | 0xE0 | 0xFF) {
        return None;
    }
    for index in 1..4u16 {
        let mut head = [0u8; 9];
        if c.control(device, 0x80, 6, 0x200 | index, 0, &mut head).ok()? < 9 {
            return None;
        }
        let total = (u16::from_le_bytes([head[2], head[3]]) as usize).clamp(9, 2048);
        let mut config = alloc::vec![0u8; total];
        let got = c.control(device, 0x80, 6, 0x200 | index, 0, &mut config).ok()?;
        config.truncate(got);
        if config.len() >= 6 && has_ecm(&config) {
            c.control(device, 0x00, 9, config[5] as u16, 0, &mut []).ok()?; // SET_CONFIGURATION
            c.devices[device].config = config.clone();
            return Some(config);
        }
    }
    None
}

/// Takes the device if it is a CDC ECM network adapter.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Card> {
    // This driver handles hot plug, the Linux driver layer does not yet: adapters it can run stay with it. The others
    // are left to the Linux drivers; a build with `DERP_LX_USB` hands these over too (for tests of the layer).
    if cfg!(feature = "linux-drivers") && option_env!("DERP_LX_USB").is_some() {
        return None;
    }
    if c.devices[device].dead {
        return None;
    }
    let mut config = c.devices[device].config.clone();
    if !has_ecm(&config) {
        config = other_configuration(c, device)?;
    }
    let (control, string) = mac_string(&config)?;
    let data = xhci::interfaces_with_alt(&config, 1).into_iter().find(|i| i.class[0] == 0x0A)?;
    let (input, _) = data.endpoint(2, true)?;
    let (output, packet) = data.endpoint(2, false)?;
    // the MAC address first: an adapter without a usable one is left alone
    let mut descriptor = [0u8; 32];
    let got = c.control(device, 0x80, 6, 0x0300 | string as u16, 0x0409, &mut descriptor).ok()?;
    let Some(mac) = parse_mac(&descriptor[..got.min(32)]) else {
        println!("usb-ethernet: no usable MAC address");
        return None;
    };
    if c.control(device, 0x01, 11, 1, data.number as u16, &mut []).is_err() || c.configure(device, &data).is_err() {
        println!("usb-ethernet: configuration failed");
        return None;
    }
    // SET_ETHERNET_PACKET_FILTER: directed and broadcast frames
    let _ = c.control(device, 0x21, 0x43, 0x000C, control as u16, &mut []);
    let (rx, tx) = (Dma::new(BUFFER)?, Dma::new(BUFFER)?);
    let queued = c.submit(device, input, rx.addr(), BUFFER as u32).is_ok();
    c.devices[device].drivers.push("ethernet");
    delay_ms(10);
    Some(Card {
        controller,
        device,
        generation: c.devices[device].generation,
        input,
        output,
        packet: (packet & 0x7FF).max(8) as usize,
        mac,
        rx,
        tx,
        queued,
    })
}

impl Card {
    /// Runs `job` on the controller if the device is still the one this card started on.
    fn with<T>(&mut self, wait: bool, job: impl FnOnce(&mut Card, &mut Controller) -> T) -> Option<T> {
        let mut usb = if wait { USB.lock() } else { USB.try_lock()? };
        let c = usb.controllers.get_mut(self.controller)?;
        let d = c.devices.get(self.device)?;
        if d.dead || d.generation != self.generation {
            return None;
        }
        Some(job(self, c))
    }

    pub fn link_up(&mut self) -> bool {
        self.with(true, |_, _| ()).is_some()
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > 1514 {
            return false;
        }
        self.with(true, |card, c| {
            let mut length = frame.len();
            let bytes = card.tx.bytes();
            bytes[..length].copy_from_slice(frame);
            if length % card.packet == 0 {
                bytes[length] = 0; // a transfer of whole packets would not end: one more byte does
                length += 1;
            }
            c.transfer(card.device, card.output, card.tx.addr(), length as u32, 1000).is_ok()
        })
        .unwrap_or(false)
    }

    /// The next received frame, if one has arrived.
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        self.with(false, |card, c| {
            if !card.queued {
                card.queued = c.submit(card.device, card.input, card.rx.addr(), BUFFER as u32).is_ok();
                return None;
            }
            match c.result(card.device, card.input) {
                Ok(None) => None,
                Ok(Some(length)) => {
                    let frame = (length > 0).then(|| card.rx.bytes()[..length.min(BUFFER)].to_vec());
                    card.queued = c.submit(card.device, card.input, card.rx.addr(), BUFFER as u32).is_ok();
                    frame
                }
                Err(_) => {
                    card.queued = false;
                    None
                }
            }
        })
        .flatten()
    }
}
