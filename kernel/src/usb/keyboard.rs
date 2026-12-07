//! USB HID boot keyboard, German layout. No key repeat.
//! One transfer is kept queued on the interrupt endpoint.

use super::xhci::{self, Controller};
use crate::dma::Dma;
use crate::input::{KeyEvent, Mods, Source};
use crate::{println, text};
use alloc::collections::VecDeque;

// HID usages 0x04..=0x38
const NORMAL: &str = "abcdefghijklmnopqrstuvwxzy1234567890\n\x1b\x08\t ß'ü+##öä^,.-";
const SHIFTED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXZY!\"§$%&/()=\n\x1b\x08\t ?`Ü*''ÖÄ°;:_";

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

fn altgr(usage: u8) -> char {
    match usage {
        0x08 => '€',
        0x14 => '@',
        0x10 => 'µ',
        0x1F => '²',
        0x20 => '³',
        0x24 => '{',
        0x25 => '[',
        0x26 => ']',
        0x27 => '}',
        0x2D => '\\',
        0x30 => '~',
        0x64 => '|',
        _ => '\0',
    }
}

impl Keyboard {
    fn translate(&mut self, usage: u8, modifiers: u8) -> char {
        let mut shift = modifiers & 0x22 != 0;
        // right Alt, or Ctrl+Alt
        if modifiers & 0x40 != 0 || (modifiers & 0x11 != 0 && modifiers & 0x04 != 0) {
            return altgr(usage);
        }
        match usage {
            0x39 => {
                self.caps_lock = !self.caps_lock;
                '\0'
            }
            0x04..=0x38 => {
                if self.caps_lock && (usage <= 0x1D || [0x2F, 0x33, 0x34].contains(&usage)) {
                    shift = !shift;
                }
                let table = if shift { SHIFTED } else { NORMAL };
                table.chars().nth(usage as usize - 4).unwrap_or('\0')
            }
            0x51 => crate::text::DOWN,
            0x52 => crate::text::UP,
            0x54..=0x63 => b"/*-+\n1234567890,"[usage as usize - 0x54] as char,
            0x64 => {
                if shift {
                    '>'
                } else {
                    '<'
                }
            }
            _ => '\0',
        }
    }

    /// The meaning of a key: Ctrl+letter is the control code, keys without a character are cursor and function keys.
    fn key(&mut self, usage: u8, modifiers: u8) -> char {
        if modifiers & 0x11 != 0 && modifiers & 0x44 == 0 && (0x04..=0x1D).contains(&usage) {
            let letter = NORMAL.chars().nth(usage as usize - 4).unwrap_or('\0');
            if letter.is_ascii_lowercase() {
                return (letter as u8 & 0x1F) as char;
            }
        }
        match self.translate(usage, modifiers) {
            '\0' => match usage {
                0x3A..=0x45 => text::function(usage as usize - 0x3A + 1),
                0x49 => text::INSERT,
                0x4A => text::HOME,
                0x4B => text::PAGE_UP,
                0x4C => text::DELETE,
                0x4D => text::END,
                0x4E => text::PAGE_DOWN,
                0x4F => text::RIGHT,
                0x50 => text::LEFT,
                _ => '\0',
            },
            c => c,
        }
    }

    pub fn poll(&mut self, c: &mut Controller, typed: &mut VecDeque<KeyEvent>) {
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
                    let mods = Mods::of(0)
                        .with(Mods::SHIFT, r[0] & 0x22 != 0)
                        .with(Mods::CTRL, r[0] & 0x11 != 0)
                        .with(Mods::ALT, r[0] & 0x04 != 0)
                        .with(Mods::ALTGR, r[0] & 0x40 != 0);
                    let event = |code: u8, key: char, pressed: bool| KeyEvent {
                        source: Source::Usb,
                        code: code as u16,
                        key,
                        pressed,
                        repeat: false,
                        mods,
                    };
                    for &usage in &r[2..] {
                        if usage >= 4 && !self.last[2..].contains(&usage) && typed.len() < 64 {
                            let key = self.key(usage, r[0]);
                            typed.push_back(event(usage, key, true));
                        }
                    }
                    for &usage in &self.last[2..] {
                        if usage >= 4 && !r[2..].contains(&usage) && typed.len() < 64 {
                            typed.push_back(event(usage, '\0', false));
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
    Some(Keyboard {
        controller,
        device,
        endpoint,
        length,
        errors: 0,
        report,
        last: [0; 8],
        caps_lock: false,
        reports: 0,
    })
}
