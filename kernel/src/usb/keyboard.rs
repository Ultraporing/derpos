//! USB HID boot keyboard, German layout, characters in CP437. No key repeat.
//! One transfer is kept queued on the interrupt endpoint.

use super::xhci::{self, Controller};
use crate::dma::Dma;
use crate::println;
use alloc::collections::VecDeque;

// HID usages 0x04..=0x38
const NORMAL: &[u8; 53] = b"abcdefghijklmnopqrstuvwxzy1234567890\n\x1b\x08\t \xe1'\x81+##\x94\x84^,.-";
const SHIFTED: &[u8; 53] = b"ABCDEFGHIJKLMNOPQRSTUVWXZY!\"\x15$%&/()=\n\x1b\x08\t ?`\x9a*''\x99\x8e\xf8;:_";

pub struct Keyboard {
    pub controller: usize,
    device: usize,
    endpoint: u8,
    length: u32,
    errors: u8,
    report: Dma,
    last: [u8; 8],
    caps_lock: bool,
    pub reports: u64,
}

fn altgr(usage: u8) -> u8 {
    match usage {
        0x14 => b'@',
        0x10 => 0xE6, // micro
        0x1F => 0xFD, // superscript two
        0x24 => b'{',
        0x25 => b'[',
        0x26 => b']',
        0x27 => b'}',
        0x2D => b'\\',
        0x30 => b'~',
        0x64 => b'|',
        _ => 0,
    }
}

impl Keyboard {
    fn translate(&mut self, usage: u8, modifiers: u8) -> u8 {
        let mut shift = modifiers & 0x22 != 0;
        // right Alt, or Ctrl+Alt
        if modifiers & 0x40 != 0 || (modifiers & 0x11 != 0 && modifiers & 0x04 != 0) {
            return altgr(usage);
        }
        match usage {
            0x39 => {
                self.caps_lock = !self.caps_lock;
                0
            }
            0x04..=0x38 => {
                if self.caps_lock && (usage <= 0x1D || [0x2F, 0x33, 0x34].contains(&usage)) {
                    shift = !shift;
                }
                if shift { SHIFTED[usage as usize - 4] } else { NORMAL[usage as usize - 4] }
            }
            0x54..=0x63 => b"/*-+\n1234567890,"[usage as usize - 0x54],
            0x64 => if shift { b'>' } else { b'<' },
            _ => 0,
        }
    }

    pub fn poll(&mut self, c: &mut Controller, typed: &mut VecDeque<u8>) {
        if self.errors >= 3 {
            return;
        }
        match c.result(self.device, self.endpoint) {
            Ok(None) => return,
            Ok(Some(length)) => {
                self.errors = 0;
                let r: [u8; 8] = self.report.bytes()[..8].try_into().unwrap_or([0; 8]);
                // r[2] == 1: too many keys
                if length >= 8 && r[2] != 1 {
                    self.reports += 1;
                    for &usage in &r[2..] {
                        if usage >= 4 && !self.last[2..].contains(&usage) {
                            let ch = self.translate(usage, r[0]);
                            if ch != 0 && typed.len() < 64 {
                                typed.push_back(ch);
                            }
                        }
                    }
                    self.last = r;
                }
            }
            Err(_) => {
                self.errors += 1;
                if self.errors >= 3 {
                    println!("usb keyboard: too many errors, ignored from now on");
                    return;
                }
            }
        }
        if c.submit(self.device, self.endpoint, self.report.addr(), self.length).is_err() {
            self.errors = 3;
        }
    }
}

/// Takes the device if it has a boot keyboard interface.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Keyboard> {
    if c.devices[device].dead {
        return None;
    }
    let interface = xhci::interfaces(&c.devices[device].config).into_iter().find(|i| i.class == [3, 1, 1])?;
    let (endpoint, packet) = interface.endpoint(3, true)?;
    if c.configure(device, &interface).is_err() {
        println!("usb keyboard: configuration failed");
        return None;
    }
    let _ = c.control(device, 0x21, 0x0B, 0, interface.number as u16, &mut []); // boot protocol
    let _ = c.control(device, 0x21, 0x0A, 0, interface.number as u16, &mut []); // report on change
    let report = Dma::new(4096)?;
    let length = ((packet & 0x7FF) as u32).clamp(8, 64);
    c.submit(device, endpoint, report.addr(), length).ok()?;
    c.devices[device].drivers.push("keyboard");
    Some(Keyboard { controller, device, endpoint, length, errors: 0, report, last: [0; 8], caps_lock: false, reports: 0 })
}
