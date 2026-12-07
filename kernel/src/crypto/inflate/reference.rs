//! The straightforward inflate decoder: a 9-bit lookup table for short codes, bit-by-bit decoding for long ones,
//! one symbol per step. The fast decoder in `fast.rs` is compared against it by the self test and the benchmark.

use super::{Bits, DISTANCE_BASE, DISTANCE_EXTRA, LENGTH_BASE, LENGTH_EXTRA, TRUNCATED};
use crate::crypto::{Result, copy_match, reserve};
use alloc::vec::Vec;

const MAX_BITS: usize = 15;
const FAST_BITS: u32 = 9;
const SYMBOLS: usize = 288;

/// A canonical Huffman code. Short codes are looked up in `fast`, longer ones
/// are decoded bit by bit.
struct Huffman {
    fast: [u16; 1 << FAST_BITS], // symbol << 4 | length, 0 = not a short code
    count: [u16; MAX_BITS + 1],  // codes of each length
    symbols: [u16; SYMBOLS],     // ordered by code
}

impl Huffman {
    const EMPTY: Huffman = Huffman { fast: [0; 1 << FAST_BITS], count: [0; MAX_BITS + 1], symbols: [0; SYMBOLS] };

    /// `lengths`: at most 288 code lengths of at most 15. An incomplete code is
    /// only accepted if `sparse` and it has at most one code, of length 1.
    fn build(&mut self, lengths: &[u8], sparse: bool) -> Result<()> {
        *self = Huffman::EMPTY;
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
            if l as u32 <= FAST_BITS {
                // Codes arrive most significant bit first.
                let reversed = code[l].reverse_bits() >> (32 - l);
                for i in (reversed as usize..1 << FAST_BITS).step_by(1 << l) {
                    self.fast[i] = (symbol << 4 | l) as u16;
                }
            }
            code[l] += 1;
        }
        Ok(())
    }

    fn decode(&self, bits: &mut Bits) -> Result<u16> {
        if bits.count < MAX_BITS as u32 {
            bits.refill();
        }
        let entry = self.fast[bits.buffer as usize & ((1 << FAST_BITS) - 1)];
        if entry != 0 {
            bits.consume(entry as u32 & 15)?;
            return Ok(entry >> 4);
        }
        let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
        for l in 1..=MAX_BITS {
            code |= (bits.buffer >> (l - 1)) as u32 & 1;
            let n = self.count[l] as u32;
            if code - first < n {
                bits.consume(l as u32)?;
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code")
    }
}

fn fixed_codes(literals: &mut Huffman, distances: &mut Huffman) -> Result<()> {
    let mut lengths = [8u8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    literals.build(&lengths, false)?;
    // 30 and 31 take part in the code but are rejected when decoded.
    distances.build(&[5; 32], false)
}

/// Reads the code descriptions at the start of a dynamic block.
fn dynamic_codes(bits: &mut Bits, literals: &mut Huffman, distances: &mut Huffman) -> Result<()> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let literal_count = bits.take(5)? as usize + 257;
    let distance_count = bits.take(5)? as usize + 1;
    let meta_count = bits.take(4)? as usize + 4;
    if literal_count > 286 || distance_count > 30 {
        return Err("too many Huffman symbols");
    }
    let mut meta = [0u8; 19];
    for &i in &ORDER[..meta_count] {
        meta[i] = bits.take(3)? as u8;
    }
    // `distances` serves as the code for the code lengths first.
    distances.build(&meta, false)?;
    let total = literal_count + distance_count;
    let mut lengths = [0u8; 286 + 30];
    let mut n = 0;
    while n < total {
        let symbol = distances.decode(bits)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 if n > 0 => (lengths[n - 1], 3 + bits.take(2)?),
            17 => (0, 3 + bits.take(3)?),
            18 => (0, 11 + bits.take(7)?),
            _ => return Err("bad code length repeat"),
        };
        let end = n + repeat as usize;
        if end > total {
            return Err("bad code length repeat");
        }
        lengths[n..end].fill(value);
        n = end;
    }
    if lengths[256] == 0 {
        return Err("no end-of-block code");
    }
    literals.build(&lengths[..literal_count], true)?;
    distances.build(&lengths[literal_count..total], true)
}

fn compressed_block(
    bits: &mut Bits,
    literals: &Huffman,
    distances: &Huffman,
    out: &mut Vec<u8>,
    start: usize,
    max: usize,
) -> Result<()> {
    loop {
        let symbol = literals.decode(bits)? as usize;
        if symbol < 256 {
            reserve(out, 1, max)?;
            out.push(symbol as u8);
            continue;
        }
        if symbol == 256 {
            return Ok(());
        }
        let i = symbol - 257;
        let (Some(&base), Some(&extra)) = (LENGTH_BASE.get(i), LENGTH_EXTRA.get(i)) else {
            return Err("bad length symbol");
        };
        let length = base as usize + bits.take(extra as u32)? as usize;
        let d = distances.decode(bits)? as usize;
        let (Some(&base), Some(&extra)) = (DISTANCE_BASE.get(d), DISTANCE_EXTRA.get(d)) else {
            return Err("bad distance symbol");
        };
        let distance = base as usize + bits.take(extra as u32)? as usize;
        if distance > out.len() - start {
            return Err("distance before start of output");
        }
        reserve(out, length, max)?;
        copy_match(out, distance, length);
    }
}

/// Appends one DEFLATE stream to `out`, which may not grow beyond `max` bytes.
/// Returns the number of input bytes the stream occupied.
fn inflate_into(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<usize> {
    let start = out.len();
    let mut bits = Bits { data, next: 0, buffer: 0, count: 0 };
    let (mut literals, mut distances) = (Huffman::EMPTY, Huffman::EMPTY);
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                let at = bits.align();
                let header = data.get(at..).and_then(|d| d.first_chunk::<4>()).ok_or(TRUNCATED)?;
                let length = u16::from_le_bytes([header[0], header[1]]);
                if length != !u16::from_le_bytes([header[2], header[3]]) {
                    return Err("bad stored block length");
                }
                let end = at + 4 + length as usize;
                let stored = data.get(at + 4..end).ok_or(TRUNCATED)?;
                reserve(out, stored.len(), max)?;
                out.extend_from_slice(stored);
                bits.next = end;
            }
            kind @ (1 | 2) => {
                if kind == 1 {
                    fixed_codes(&mut literals, &mut distances)?;
                } else {
                    dynamic_codes(&mut bits, &mut literals, &mut distances)?;
                }
                compressed_block(&mut bits, &literals, &distances, out, start, max)?;
            }
            _ => return Err("bad block type"),
        }
        if last {
            return Ok(bits.align());
        }
    }
}

/// Decompresses a raw DEFLATE stream. Bytes after the stream are ignored.
pub fn inflate(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    inflate_into(data, &mut out, max_out)?;
    Ok(out)
}
