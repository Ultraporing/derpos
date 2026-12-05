//! Decompression of DEFLATE (RFC 1951), zlib (RFC 1950) and gzip (RFC 1952).

use super::crc32::crc32;
use super::{Result, copy_match, reserve};
use alloc::vec::Vec;

const TRUNCATED: &str = "truncated compressed data";

/// Reads bits, least significant first.
struct Bits<'a> {
    data: &'a [u8],
    next: usize, // first byte not yet in `buffer`
    buffer: u64, // bits above `count` are zero
    count: u32,
}

impl Bits<'_> {
    fn refill(&mut self) {
        while self.count <= 56 {
            let Some(&b) = self.data.get(self.next) else { break };
            self.buffer |= (b as u64) << self.count;
            self.count += 8;
            self.next += 1;
        }
    }

    fn consume(&mut self, n: u32) -> Result<()> {
        if n > self.count {
            return Err(TRUNCATED);
        }
        self.buffer >>= n;
        self.count -= n;
        Ok(())
    }

    /// The next `n <= 16` bits as a number.
    fn take(&mut self, n: u32) -> Result<u32> {
        if self.count < n {
            self.refill();
        }
        let value = self.buffer as u32 & ((1 << n) - 1);
        self.consume(n)?;
        Ok(value)
    }

    /// Drops the rest of the current byte and returns the number of bytes used.
    fn align(&mut self) -> usize {
        let used = self.next - (self.count / 8) as usize;
        (self.next, self.buffer, self.count) = (used, 0, 0);
        used
    }
}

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

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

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

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 is the most bytes that cannot overflow the sums.
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

/// Decompresses a zlib stream. Preset dictionaries are not supported; bytes
/// after the checksum are ignored.
pub fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let &[method, flags, ref body @ ..] = data else { return Err(TRUNCATED) };
    if method & 15 != 8 || method >> 4 > 7 || u16::from_be_bytes([method, flags]) % 31 != 0 {
        return Err("not a zlib stream");
    }
    if flags & 0x20 != 0 {
        return Err("preset dictionary not supported");
    }
    let mut out = Vec::new();
    let used = inflate_into(body, &mut out, max_out)?;
    let check = body.get(used..).and_then(|d| d.first_chunk::<4>()).ok_or(TRUNCATED)?;
    if u32::from_be_bytes(*check) != adler32(&out) {
        return Err("Adler-32 mismatch");
    }
    Ok(out)
}

/// Length of the gzip member header at the start of `data`.
fn gzip_header(data: &[u8]) -> Result<usize> {
    let header = data.first_chunk::<10>().ok_or(TRUNCATED)?;
    let flags = header[3];
    if header[..3] != [0x1F, 0x8B, 8] || flags & 0xE0 != 0 {
        return Err("not a gzip stream");
    }
    let mut at = 10;
    if flags & 4 != 0 {
        let n = data.get(at..).and_then(|d| d.first_chunk::<2>()).ok_or(TRUNCATED)?;
        at += 2 + u16::from_le_bytes(*n) as usize;
    }
    for flag in [8, 16] {
        // name, comment: zero-terminated
        if flags & flag != 0 {
            let rest = data.get(at..).ok_or(TRUNCATED)?;
            at += rest.iter().position(|&b| b == 0).ok_or(TRUNCATED)? + 1;
        }
    }
    if flags & 2 != 0 {
        let stored = data.get(at..).and_then(|d| d.first_chunk::<2>()).ok_or(TRUNCATED)?;
        if u16::from_le_bytes(*stored) != crc32(&data[..at]) as u16 {
            return Err("gzip header checksum mismatch");
        }
        at += 2;
    }
    if at > data.len() {
        return Err(TRUNCATED);
    }
    Ok(at)
}

/// Decompresses a gzip file: one or more members, optionally followed by zero
/// padding.
pub fn gzip_decompress(mut data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let body = &data[gzip_header(data)?..];
        let start = out.len();
        let used = inflate_into(body, &mut out, max_out)?;
        let trailer = body.get(used..).and_then(|d| d.first_chunk::<8>()).ok_or(TRUNCATED)?;
        let [c0, c1, c2, c3, n0, n1, n2, n3] = *trailer;
        let member = &out[start..];
        if u32::from_le_bytes([c0, c1, c2, c3]) != crc32(member) {
            return Err("gzip CRC mismatch");
        }
        if u32::from_le_bytes([n0, n1, n2, n3]) != member.len() as u32 {
            return Err("gzip length mismatch");
        }
        data = &body[used + 8..];
        if data.iter().all(|&b| b == 0) {
            return Ok(out);
        }
    }
}
