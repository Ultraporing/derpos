//! The two 8237 DMA controllers of a PC: channels 0-3 move bytes (ports 00h-0Fh), channels 4-7 move 16-bit words
//! (ports C0h-DFh, word addresses: the address counts words, the page's bit 0 is unused). Only what the Sound Blaster
//! needs is done: address, count, page, the flip-flop and the auto-init bit of the mode. Transfers are pulled by the
//! card as it plays; every read is bounded by guest memory, so an address past its end stops the transfer.

#[derive(Default, Clone, Copy)]
struct Channel {
    base_address: u16,
    base_count: u16,
    address: u16,
    count: u16,
    page: u8,
    auto_init: bool,
}

#[derive(Default)]
pub struct Dma {
    channels: [Channel; 8],
    /// The low/high flip-flop of each controller (byte, word).
    flip: [bool; 2],
}

/// The page register port of each channel.
const PAGES: [u16; 8] = [0x87, 0x83, 0x81, 0x82, 0x8F, 0x8B, 0x89, 0x8A];

/// What a port of the controllers is: (channel, is count) for address and count registers.
fn register(port: u16) -> Option<(usize, bool)> {
    match port {
        0x00..=0x07 => Some(((port / 2) as usize, port & 1 == 1)),
        0xC0..=0xCF if port & 1 == 0 => Some((4 + ((port - 0xC0) / 4) as usize, port & 2 != 0)),
        _ => None,
    }
}

impl Dma {
    fn flip_next(&mut self, word: bool) -> bool {
        let high = self.flip[word as usize];
        self.flip[word as usize] = !high;
        high
    }

    pub fn port_in(&mut self, port: u16) -> Option<u8> {
        if let Some((n, is_count)) = register(port) {
            let high = self.flip_next(n >= 4);
            let c = &self.channels[n];
            return Some((if is_count { c.count } else { c.address }).to_le_bytes()[high as usize]);
        }
        PAGES.iter().position(|&p| p == port).map(|n| self.channels[n].page)
    }

    pub fn port_out(&mut self, port: u16, value: u8) -> bool {
        if let Some((n, is_count)) = register(port) {
            let high = self.flip_next(n >= 4);
            let c = &mut self.channels[n];
            let register = if is_count { &mut c.count } else { &mut c.address };
            let [low, hi] = register.to_le_bytes();
            *register = u16::from_le_bytes(if high { [low, value] } else { [value, hi] });
            c.base_address = c.address;
            c.base_count = c.count;
            return true;
        }
        if let Some(n) = PAGES.iter().position(|&p| p == port) {
            self.channels[n].page = value;
            return true;
        }
        match port {
            // mode: the channel in bits 0-1, auto-init in bit 4
            0x0B => self.channels[(value & 3) as usize].auto_init = value & 0x10 != 0,
            0xD6 => self.channels[4 + (value & 3) as usize].auto_init = value & 0x10 != 0,
            // clear the flip-flop; the master clear also does
            0x0C | 0x0D => self.flip[0] = false,
            0xD8 | 0xDA => self.flip[1] = false,
            // masks, requests, commands: accepted, the card pulls by itself
            0x08..=0x0F | 0xD0..=0xDF => {}
            _ => return false,
        }
        true
    }

    /// One transfer of `channel` from `ram`: a byte (channels 0-3) or a little-endian word (4-7).
    pub fn transfer(&mut self, channel: usize, ram: &[u8]) -> Option<u16> {
        let c = &mut self.channels[channel];
        let value = if channel < 4 {
            *ram.get((c.page as usize) << 16 | c.address as usize)? as u16
        } else {
            let at = (c.page as usize & 0xFE) << 16 | (c.address as usize) << 1;
            u16::from_le_bytes(ram.get(at..at + 2)?.try_into().ok()?)
        };
        c.address = c.address.wrapping_add(1);
        if c.count == 0 {
            // terminal count: auto-init channels start over
            if c.auto_init {
                c.address = c.base_address;
                c.count = c.base_count;
            } else {
                c.count = 0xFFFF;
            }
        } else {
            c.count -= 1;
        }
        Some(value)
    }
}
