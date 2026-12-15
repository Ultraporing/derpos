//! The two bit readers of zstd: front to back for table descriptions, back to front for entropy coded streams.

use super::{BAD, Result};

/// Little endian bit reader, front to back (table descriptions).
pub(super) struct Forward<'a> {
    pub(super) data: &'a [u8],
    pub(super) bit: usize,
}

impl Forward<'_> {
    pub(super) fn peek(&self, n: u32) -> u32 {
        let mut v = 0u64;
        for i in 0..5 {
            v |= (*self.data.get(self.bit / 8 + i).unwrap_or(&0) as u64) << (8 * i);
        }
        ((v >> (self.bit % 8)) & ((1u64 << n) - 1)) as u32
    }
    pub(super) fn read(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.bit += n as usize;
        v
    }
    pub(super) fn bytes_used(&self) -> usize {
        self.bit.div_ceil(8)
    }
}

/// Bit reader from the end towards the start (the entropy coded streams).
pub(super) struct Backward<'a> {
    data: &'a [u8],
    pub(super) pos: usize, // bits not yet read
    pub(super) over: bool, // asked for more than there was
}

impl<'a> Backward<'a> {
    pub(super) fn new(data: &'a [u8]) -> Result<Self> {
        let last = *data.last().ok_or(BAD)?;
        if last == 0 {
            return Err(BAD);
        }
        Ok(Backward { data, pos: (data.len() - 1) * 8 + (7 - last.leading_zeros() as usize), over: false })
    }
    fn bits(&self, start: usize, n: u32) -> u64 {
        let mut v = 0u64;
        for i in 0..8 {
            v |= (*self.data.get(start / 8 + i).unwrap_or(&0) as u64) << (8 * i);
        }
        (v >> (start % 8)) & ((1u64 << n) - 1)
    }
    /// The next `n` (at most 32) bits without consuming them; zeros past the start.
    pub(super) fn peek(&self, n: u32) -> u64 {
        let n = n as usize;
        if self.pos >= n { self.bits(self.pos - n, n as u32) } else { self.bits(0, self.pos as u32) << (n - self.pos) }
    }
    pub(super) fn read(&mut self, n: u32) -> u64 {
        let v = self.peek(n);
        if self.pos >= n as usize {
            self.pos -= n as usize;
        } else {
            self.pos = 0;
            self.over = true;
        }
        v
    }
}
