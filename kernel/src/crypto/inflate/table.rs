//! Huffman decoding tables with combined entries. One lookup of the next bits gives, for a literal/length code,
//! everything the decoder needs: what kind of symbol it is, how many bits the code takes, how many extra bits
//! follow and the base value of the length (so there is no second lookup in `LENGTH_BASE`/`LENGTH_EXTRA`); the
//! same for distance codes. Codes that are longer than the table is wide are decoded bit by bit.
//!
//! An entry is `value << 16 | flags | extra << 4 | code length`; 0 means "longer than the table".

use super::{DISTANCE_BASE, DISTANCE_EXTRA, LENGTH_BASE, LENGTH_EXTRA};
use crate::crypto::Result;

const MAX_BITS: usize = 15;
const SYMBOLS: usize = 288;

/// A literal; `value` is the byte.
pub const LITERAL: u32 = 1 << 8;
/// A length or distance with extra bits; `value` is its base.
pub const LENGTH: u32 = 1 << 9;
pub const END: u32 = 1 << 10;
/// A symbol that may not occur (286, 287 and the distances 30, 31).
const BAD: u32 = 1 << 11;
/// Any other symbol (the code lengths code); `value` is the symbol.
const PLAIN: u32 = 1 << 12;

#[derive(Clone, Copy)]
pub enum Kind {
    Literals,
    Distances,
    Plain,
}

fn entry(kind: Kind, symbol: usize, length: usize) -> u32 {
    let length = length as u32;
    match kind {
        Kind::Literals => match symbol {
            0..=255 => LITERAL | length | (symbol as u32) << 16,
            256 => END | length,
            257..=285 => {
                let i = symbol - 257;
                LENGTH | length | (LENGTH_EXTRA[i] as u32) << 4 | (LENGTH_BASE[i] as u32) << 16
            }
            _ => BAD | length,
        },
        Kind::Distances => match DISTANCE_BASE.get(symbol) {
            Some(&base) => LENGTH | length | (DISTANCE_EXTRA[symbol] as u32) << 4 | (base as u32) << 16,
            None => BAD | length,
        },
        Kind::Plain => PLAIN | length | (symbol as u32) << 16,
    }
}

pub fn is_bad(entry: u32) -> bool {
    entry & BAD != 0
}

pub fn value(entry: u32) -> usize {
    (entry >> 16) as usize
}

pub fn extra_bits(entry: u32) -> u32 {
    (entry >> 4) & 15
}

pub fn code_bits(entry: u32) -> u32 {
    entry & 15
}

/// A canonical Huffman code; `N` is the width of the lookup table in entries (a power of two).
pub struct Table<const N: usize> {
    pub fast: [u32; N],
    count: [u16; MAX_BITS + 1], // codes of each length
    symbols: [u16; SYMBOLS],    // ordered by code
    kind: Kind,
}

pub type LiteralTable = Table<1024>;
pub type DistanceTable = Table<256>;
/// Code lengths of the code lengths code are at most 7.
pub type MetaTable = Table<128>;

impl<const N: usize> Table<N> {
    pub const MASK: usize = N - 1;
    const BITS: usize = N.trailing_zeros() as usize;

    pub const EMPTY: Self = Table { fast: [0; N], count: [0; MAX_BITS + 1], symbols: [0; SYMBOLS], kind: Kind::Plain };

    /// `lengths`: at most 288 code lengths of at most 15. An incomplete code is only accepted if `sparse` and it
    /// has at most one code, of length 1.
    pub fn build(&mut self, lengths: &[u8], sparse: bool, kind: Kind) -> Result<()> {
        *self = Self::EMPTY;
        self.kind = kind;
        for &l in lengths {
            self.count[l as usize] += 1;
        }
        self.count[0] = 0;
        let mut left = 1i32; // unused codes at the current length
        let mut total = 0;
        for &n in &self.count[1..] {
            left = left * 2 - n as i32;
            if left < 0 {
                return Err("oversubscribed Huffman code");
            }
            total += n;
        }
        if left > 0 && !(sparse && total == self.count[1] && total <= 1) {
            return Err("incomplete Huffman code");
        }
        let mut offset = [0u16; MAX_BITS + 1]; // next index into `symbols`
        let mut code = [0u32; MAX_BITS + 1]; // next code of each length
        for l in 1..=MAX_BITS {
            offset[l] = offset[l - 1] + self.count[l - 1];
            code[l] = (code[l - 1] + self.count[l - 1] as u32) << 1;
        }
        for (symbol, &l) in lengths.iter().enumerate() {
            let l = l as usize;
            if l == 0 {
                continue;
            }
            self.symbols[offset[l] as usize] = symbol as u16;
            offset[l] += 1;
            if l <= Self::BITS {
                // Codes arrive most significant bit first.
                let reversed = code[l].reverse_bits() >> (32 - l);
                let e = entry(kind, symbol, l);
                for i in (reversed as usize..N).step_by(1 << l) {
                    self.fast[i] = e;
                }
            }
            code[l] += 1;
        }
        Ok(())
    }

    /// Decodes a code that is longer than the table is wide, from the low bits of `buffer`.
    pub fn long_code(&self, buffer: u64) -> Option<u32> {
        let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
        for l in 1..=MAX_BITS {
            code |= (buffer >> (l - 1)) as u32 & 1;
            let n = self.count[l] as u32;
            if code - first < n {
                return Some(entry(self.kind, self.symbols[(index + code - first) as usize] as usize, l));
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        None
    }
}
