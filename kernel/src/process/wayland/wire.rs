//! The Wayland wire format: a message is an object id, then opcode and length in one word, then the arguments, all in
//! 32 bit words. Strings and arrays carry their length and are padded to a word. Everything read here comes from a
//! program: every length is checked against the message.

use alloc::string::String;
use alloc::vec::Vec;

/// The longest message a client may send (libwayland's own limit).
pub const MAX_MESSAGE: usize = 4096;
pub const HEADER: usize = 8;

/// Why a connection ends: `wl_display.error` with this object and code.
pub struct Fault {
    pub object: u32,
    pub code: u32,
    pub text: &'static str,
}

/// `wl_display` error codes.
pub const INVALID_OBJECT: u32 = 0;
pub const INVALID_METHOD: u32 = 1;
pub const NO_MEMORY: u32 = 2;

pub fn fault(object: u32, code: u32, text: &'static str) -> Fault {
    Fault { object, code, text }
}

/// The arguments of one message.
pub struct Args<'a> {
    data: &'a [u8],
    object: u32,
}

impl<'a> Args<'a> {
    pub fn new(object: u32, data: &'a [u8]) -> Args<'a> {
        Args { data, object }
    }

    fn bad(&self) -> Fault {
        fault(self.object, INVALID_METHOD, "message too short")
    }

    pub fn uint(&mut self) -> Result<u32, Fault> {
        let (word, rest) = self.data.split_first_chunk::<4>().ok_or_else(|| self.bad())?;
        self.data = rest;
        Ok(u32::from_le_bytes(*word))
    }

    pub fn int(&mut self) -> Result<i32, Fault> {
        Ok(self.uint()? as i32)
    }

    /// A string argument: UTF-8 (anything else becomes replacement characters), cut to `most` characters.
    pub fn string(&mut self, most: usize) -> Result<String, Fault> {
        let length = self.uint()? as usize;
        if length > MAX_MESSAGE {
            return Err(self.bad());
        }
        let padded = length.next_multiple_of(4);
        if padded > self.data.len() {
            return Err(self.bad());
        }
        let bytes = &self.data[..length.saturating_sub(1)];
        self.data = &self.data[padded..];
        let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())];
        Ok(String::from_utf8_lossy(bytes).chars().take(most).collect())
    }
}

/// One event being built.
pub struct Event {
    data: Vec<u8>,
}

impl Event {
    pub fn new(object: u32, opcode: u16) -> Event {
        let mut data = Vec::with_capacity(32);
        data.extend_from_slice(&object.to_le_bytes());
        data.extend_from_slice(&u32::from(opcode).to_le_bytes());
        Event { data }
    }

    pub fn uint(mut self, value: u32) -> Event {
        self.data.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn int(self, value: i32) -> Event {
        self.uint(value as u32)
    }

    /// `wl_fixed_t`: 24.8.
    pub fn fixed(self, value: i32) -> Event {
        self.int(value.saturating_mul(256))
    }

    pub fn string(mut self, text: &str) -> Event {
        self = self.uint(text.len() as u32 + 1);
        self.data.extend_from_slice(text.as_bytes());
        self.data.push(0);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self
    }

    pub fn array(mut self, words: &[u32]) -> Event {
        self = self.uint(words.len() as u32 * 4);
        words.iter().fold(self, |event, &word| event.uint(word))
    }

    pub fn finish(mut self) -> Vec<u8> {
        let length = (self.data.len() as u32) << 16;
        let word = u32::from_le_bytes(self.data[4..8].try_into().unwrap()) | length;
        self.data[4..8].copy_from_slice(&word.to_le_bytes());
        self.data
    }
}
