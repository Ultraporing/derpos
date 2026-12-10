//! The keyboard: keys arrive from the host as events (`Host::poll_key`) and become what DOS programs see in two
//! ways: the BIOS keyboard buffer (INT 16h, INT 21h input) and the scan codes of the keyboard controller (port 60h, with
//! IRQ 1 = INT 9 if the program hooked it).

use super::{Dos, Host};

/// A key as the host reports it.
#[derive(Clone, Copy)]
pub struct GuestKey {
    /// The character, 0 for keys without one (cursor keys, function keys).
    pub ascii: u8,
    /// Scan code set 1 (the make code), with `extended` for the 0xE0 prefixed keys.
    pub scan: u8,
    pub extended: bool,
    pub pressed: bool,
}

const BUFFER: usize = 16;
const SCAN_QUEUE: usize = 64;

impl<H: Host> Dos<H> {
    /// Takes the host's pending keys into the BIOS buffer and the scan code queue.
    pub(super) fn pump_keys(&mut self) {
        while let Some(key) = self.host.poll_key() {
            if self.scans.len() + 2 <= SCAN_QUEUE {
                if key.extended {
                    self.scans.push_back(0xE0);
                }
                self.scans.push_back(key.scan | if key.pressed { 0 } else { 0x80 });
            }
            if key.pressed && (key.ascii != 0 || key.scan != 0) && self.typed.len() < BUFFER {
                self.typed.push_back((key.ascii, key.scan));
            }
        }
        self.pump_mouse();
    }

    /// The next key of the BIOS buffer: (ASCII, scan code). With `wait` the guest's clock stands still until one
    /// comes; `None` then means that the user stopped the program.
    pub(super) fn read_key(&mut self, wait: bool) -> Option<(u8, u8)> {
        loop {
            self.pump_keys();
            if let Some(key) = self.typed.pop_front() {
                return Some(key);
            }
            if !wait {
                return None;
            }
            if self.host.stop() {
                self.exit = Some(0xFF);
                return None;
            }
            self.present();
            self.host.idle();
        }
    }

    pub(super) fn peek_key(&mut self) -> Option<(u8, u8)> {
        self.pump_keys();
        self.typed.front().copied()
    }
}
