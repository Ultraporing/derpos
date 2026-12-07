//! Decompression of DEFLATE (RFC 1951), zlib (RFC 1950) and gzip (RFC 1952).

use super::Result;
use super::crc32::crc32;
use alloc::vec::Vec;

pub mod encode;
mod fast;
pub mod reference;
mod table;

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

const LENGTH_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Decompresses a raw DEFLATE stream. Bytes after the stream are ignored.
pub fn inflate(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    fast::inflate_into(data, &mut out, max_out)?;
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
    let used = fast::inflate_into(body, &mut out, max_out)?;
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
        let used = fast::inflate_into(body, &mut out, max_out)?;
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
