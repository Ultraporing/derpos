//! BLAKE2b (RFC 7693), unkeyed, 1 to 64 bytes of output, and the variable-length hash H' of Argon2 (RFC 9106
//! section 3.3). Known answer: RFC 7693 appendix A (checked in `selftest`).

const BLOCK: usize = 128;

const IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

#[inline(always)]
fn mix(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn compress(h: &mut [u64; 8], block: &[u8; BLOCK], counter: u128, last: bool) {
    let mut m = [0u64; 16];
    for (word, bytes) in m.iter_mut().zip(block.as_chunks::<8>().0) {
        *word = u64::from_le_bytes(*bytes);
    }
    let mut v = [0u64; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&IV);
    v[12] ^= counter as u64;
    v[13] ^= (counter >> 64) as u64;
    if last {
        v[14] = !v[14];
    }
    for round in 0..12 {
        let s = &SIGMA[round % 10];
        mix(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
        mix(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
        mix(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
        mix(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
        mix(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
        mix(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        mix(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
        mix(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

/// An incremental BLAKE2b. The last block must be compressed with the final flag, so a full buffer is only
/// compressed when more data follows.
#[derive(Clone)]
pub struct Blake2b {
    h: [u64; 8],
    buffer: [u8; BLOCK],
    used: usize,
    counter: u128,
    out: usize,
}

impl Blake2b {
    /// `out` is the length of the digest, 1 to 64 bytes (clamped).
    pub fn new(out: usize) -> Self {
        let out = out.clamp(1, 64);
        let mut h = IV;
        h[0] ^= 0x0101_0000 ^ out as u64;
        Blake2b { h, buffer: [0; BLOCK], used: 0, counter: 0, out }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.used == BLOCK {
                self.counter += BLOCK as u128;
                compress(&mut self.h, &self.buffer, self.counter, false);
                self.used = 0;
            }
            let n = data.len().min(BLOCK - self.used);
            self.buffer[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
        }
    }

    /// Writes the digest to `out[..length]` (the length given to `new`).
    pub fn finish_into(mut self, out: &mut [u8]) {
        self.counter += self.used as u128;
        self.buffer[self.used..].fill(0);
        compress(&mut self.h, &self.buffer, self.counter, true);
        let mut digest = [0u8; 64];
        for (bytes, word) in digest.as_chunks_mut::<8>().0.iter_mut().zip(self.h) {
            *bytes = word.to_le_bytes();
        }
        let n = self.out.min(out.len());
        out[..n].copy_from_slice(&digest[..n]);
        digest.fill(0);
        self.buffer.fill(0);
        core::hint::black_box((&digest, &self.buffer));
    }
}

pub fn blake2b(data: &[u8], out: &mut [u8]) {
    let mut b = Blake2b::new(out.len());
    b.update(data);
    b.finish_into(out);
}

/// H' of Argon2: a hash of any length from the 32-bit little-endian length and the parts of the input.
pub fn long_hash(parts: &[&[u8]], out: &mut [u8]) {
    let length = (out.len() as u32).to_le_bytes();
    let first = |n: usize, target: &mut [u8]| {
        let mut b = Blake2b::new(n);
        b.update(&length);
        parts.iter().for_each(|p| b.update(p));
        b.finish_into(target);
    };
    if out.len() <= 64 {
        first(out.len(), out);
        return;
    }
    // 32 bytes of each 64-byte hash, each the hash of the one before, the last one whole
    let mut v = [0u8; 64];
    first(64, &mut v);
    let mut at = 0;
    while out.len() - at > 64 {
        out[at..at + 32].copy_from_slice(&v[..32]);
        at += 32;
        let rest = out.len() - at;
        let previous = v;
        if rest > 64 {
            blake2b(&previous, &mut v);
        } else {
            blake2b(&previous, &mut v[..rest]);
            out[at..].copy_from_slice(&v[..rest]);
            at = out.len();
        }
    }
    v.fill(0);
    core::hint::black_box(&v);
}

/// RFC 7693 appendix A, and the incremental hash equals the one-shot hash across block borders.
pub fn selftest() -> bool {
    let mut d = [0u8; 64];
    blake2b(b"abc", &mut d);
    let abc = d
        == [
            0xBA, 0x80, 0xA5, 0x3F, 0x98, 0x1C, 0x4D, 0x0D, 0x6A, 0x27, 0x97, 0xB6, 0x9F, 0x12, 0xF6, 0xE9, 0x4C, 0x21,
            0x2F, 0x14, 0x68, 0x5A, 0xC4, 0xB7, 0x4B, 0x12, 0xBB, 0x6F, 0xDB, 0xFF, 0xA2, 0xD1, 0x7D, 0x87, 0xC5, 0x39,
            0x2A, 0xAB, 0x79, 0x2D, 0xC2, 0x52, 0xD5, 0xDE, 0x45, 0x33, 0xCC, 0x95, 0x18, 0xD3, 0x8A, 0xA8, 0xDB, 0xF1,
            0x92, 0x5A, 0xB9, 0x23, 0x86, 0xED, 0xD4, 0x00, 0x99, 0x23,
        ];
    let data: [u8; 300] = core::array::from_fn(|i| i as u8);
    let mut whole = [0u8; 64];
    blake2b(&data, &mut whole);
    let mut pieces = Blake2b::new(64);
    data.chunks(37).for_each(|c| pieces.update(c));
    let mut split = [0u8; 64];
    pieces.finish_into(&mut split);
    let mut exact = [0u8; 64];
    blake2b(&data[..256], &mut exact);
    abc && whole == split && exact != whole
}
