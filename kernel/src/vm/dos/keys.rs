//! The keyboard: keys arrive from the host as events (`Host::poll_key`) and become what DOS programs see in two
//! ways: the BIOS keyboard buffer (INT 16h, INT 21h input) and the scan codes of the keyboard controller (port 60h, with
//! IRQ 1 = INT 9 if the program hooked it).
//!
//! The buffer and the shift flags live where a BIOS keeps them (40:1Ah head, 40:1Ch tail, 40:1Eh-3Dh ring, 40:17h/18h
//! flags), because programs read and clear them there. The guest may write anything into head and tail: they are
//! checked at every use.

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

const SCAN_QUEUE: usize = 64;
/// Offsets in segment 40h.
const FLAGS: u16 = 0x17;
const HEAD: u16 = 0x1A;
const TAIL: u16 = 0x1C;
const RING: u16 = 0x1E;
const RING_END: u16 = 0x3E;

/// The bits of 40:17h and 40:18h a modifier key holds (locks toggle on each press instead).
fn modifier(scan: u8, extended: bool) -> Option<(u8, u8, bool)> {
    Some(match (scan, extended) {
        (0x36, false) => (0x01, 0, false),
        (0x2A, false) => (0x02, 0, false),
        (0x1D, false) => (0x04, 0x01, false),
        (0x1D, true) => (0x04, 0, false),
        (0x38, false) => (0x08, 0x02, false),
        (0x38, true) => (0x08, 0, false),
        (0x46, _) => (0x10, 0, true),
        (0x45, _) => (0x20, 0, true),
        (0x3A, _) => (0x40, 0, true),
        // the "fake shifts" a PS/2 keyboard puts around grey keys
        (0x2A | 0x36, true) => (0, 0, false),
        _ => return None,
    })
}

impl<H: Host> Dos<H> {
    fn bda_word(&mut self, at: u16) -> u16 {
        self.guest(0x40, at, 2).map_or(0, |w| u16::from_le_bytes([w[0], w[1]]))
    }

    fn set_bda_word(&mut self, at: u16, value: u16) {
        if let Some(word) = self.guest(0x40, at, 2) {
            word.copy_from_slice(&value.to_le_bytes());
        }
    }

    /// An empty buffer and no key held: the state at the start.
    pub(super) fn init_keyboard(&mut self) {
        self.set_bda_word(HEAD, RING);
        self.set_bda_word(TAIL, RING);
        self.set_bda_word(FLAGS, 0);
    }

    /// Head and tail as the program left them; anything but two positions of the ring empties it.
    fn ring(&mut self) -> (u16, u16) {
        let (head, tail) = (self.bda_word(HEAD), self.bda_word(TAIL));
        let valid = |p: u16| (RING..RING_END).contains(&p) && p % 2 == 0;
        if valid(head) && valid(tail) {
            (head, tail)
        } else {
            self.init_ring();
            (RING, RING)
        }
    }

    pub(super) fn init_ring(&mut self) {
        self.set_bda_word(HEAD, RING);
        self.set_bda_word(TAIL, RING);
    }

    fn after(position: u16) -> u16 {
        if position + 2 >= RING_END { RING } else { position + 2 }
    }

    /// Appends a key (INT 16h AH=05h and the keyboard); false if the buffer is full.
    pub(super) fn push_key(&mut self, ascii: u8, scan: u8) -> bool {
        let (head, tail) = self.ring();
        if Self::after(tail) == head {
            return false;
        }
        self.set_bda_word(tail, (scan as u16) << 8 | ascii as u16);
        self.set_bda_word(TAIL, Self::after(tail));
        true
    }

    fn front_key(&mut self) -> Option<(u8, u8)> {
        let (head, tail) = self.ring();
        if head == tail {
            return None;
        }
        let word = self.bda_word(head);
        Some((word as u8, (word >> 8) as u8))
    }

    fn pop_key(&mut self) -> Option<(u8, u8)> {
        let key = self.front_key()?;
        let (head, _) = self.ring();
        self.set_bda_word(HEAD, Self::after(head));
        // whoever takes the next key (INT 16h, line input) has left the scan code of the one before behind
        self.pending_scan = None;
        Some(key)
    }

    /// The shift flags: 40:17h in the low byte, 40:18h in the high one.
    pub(super) fn shift_flags(&mut self) -> u16 {
        self.bda_word(FLAGS)
    }

    /// Keeps the shift flags up to date; true if the key was a modifier (which never enters the buffer).
    fn track_modifier(&mut self, key: GuestKey) -> bool {
        let Some((low, high, lock)) = modifier(key.scan, key.extended) else { return false };
        let mut flags = self.shift_flags();
        let bits = (high as u16) << 8 | low as u16;
        if !lock {
            flags = if key.pressed { flags | bits } else { flags & !bits };
        } else {
            // 40:18h says that the lock key is down: its auto repeat does not toggle again
            let down = (low as u16) << 8;
            if !key.pressed {
                flags &= !down;
            } else if flags & down == 0 {
                flags = (flags ^ low as u16) | down;
            }
        }
        self.set_bda_word(FLAGS, flags);
        true
    }

    /// Takes the host's pending keys into the BIOS buffer and the scan code queue.
    pub(super) fn pump_keys(&mut self) {
        while let Some(key) = self.host.poll_key() {
            if self.scans.len() + 2 <= SCAN_QUEUE {
                if key.extended {
                    self.scans.push_back(0xE0);
                }
                self.scans.push_back(key.scan | if key.pressed { 0 } else { 0x80 });
            }
            if !self.track_modifier(key) && key.pressed && (key.ascii != 0 || key.scan != 0) {
                // the left Alt key: no character, the program sees the scan code (AltGr keeps its character)
                let alt = self.shift_flags() & 0x0200 != 0;
                self.push_key(if alt { 0 } else { key.ascii }, key.scan);
            }
        }
        self.pump_mouse();
    }

    /// The next key of the BIOS buffer: (ASCII, scan code). With `wait` the guest's clock stands still until one
    /// comes; `None` then means that the user stopped the program.
    pub(super) fn read_key(&mut self, wait: bool) -> Option<(u8, u8)> {
        loop {
            self.pump_keys();
            if let Some(key) = self.pop_key() {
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
        self.front_key()
    }

    /// The next byte of DOS console input (INT 21h 01h, 06h-08h): a key without a character is a zero, and its
    /// scan code is what the next call gets.
    pub(super) fn read_char(&mut self, wait: bool) -> Option<u8> {
        if let Some(scan) = self.pending_scan.take() {
            return Some(scan);
        }
        let (ascii, scan) = self.read_key(wait)?;
        if ascii == 0 {
            self.pending_scan = Some(scan);
        }
        Some(ascii)
    }

    /// INT 21h 0Bh: is there a byte of console input?
    pub(super) fn char_ready(&mut self) -> bool {
        self.pending_scan.is_some() || self.peek_key().is_some()
    }

    /// INT 21h 0Ch: throw away what was typed ahead.
    pub(super) fn flush_keys(&mut self) {
        self.pump_keys();
        self.pending_scan = None;
        self.init_ring();
    }
}
