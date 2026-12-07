//! CRC32C with the SSE4.2 `crc32` instruction, three streams at once.
//!
//! One `crc32` takes 3 cycles but a new one can start every cycle, so three independent streams keep the unit busy
//! (about 3x one stream). The three partial CRCs are joined by shifting a CRC register over `LONG` zero bytes, which is
//! linear in GF(2): four table lookups per shift (tables built at compile time from the software CRC).

use core::arch::asm;

/// Bytes per stream in a block (a block is `3 * LONG` bytes).
const LONG: usize = 256;

const POLY: u32 = 0x82F6_3B78;

const fn byte_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 { c >> 1 ^ POLY } else { c >> 1 };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

/// `SHIFT[k][b]`: the register `b << 8k` after `LONG` zero bytes.
const fn shift_tables() -> [[u32; 256]; 4] {
    let t = byte_table();
    let mut out = [[0u32; 256]; 4];
    let mut k = 0;
    while k < 4 {
        let mut b = 0;
        while b < 256 {
            let mut reg = (b as u32) << (8 * k);
            let mut n = 0;
            while n < LONG {
                reg = t[(reg & 0xFF) as usize] ^ reg >> 8;
                n += 1;
            }
            out[k][b] = reg;
            b += 1;
        }
        k += 1;
    }
    out
}

static SHIFT: [[u32; 256]; 4] = shift_tables();

fn shift(x: u32) -> u32 {
    SHIFT[0][(x & 0xFF) as usize] ^ SHIFT[1][(x >> 8 & 0xFF) as usize] ^ SHIFT[2][(x >> 16 & 0xFF) as usize] ^ SHIFT[3][(x >> 24) as usize]
}

#[inline(always)]
fn crc32q(crc: u64, value: u64) -> u64 {
    let mut crc = crc;
    // SAFETY: only called when the CPU has SSE4.2 (`hw::sse42`); general purpose registers only, no memory access.
    unsafe { asm!("crc32 {c}, {v}", c = inout(reg) crc, v = in(reg) value, options(pure, nomem, nostack)) };
    crc
}

#[inline(always)]
fn crc32b(crc: u32, value: u8) -> u32 {
    let mut crc = crc;
    // SAFETY: as above.
    unsafe { asm!("crc32 {c:e}, {v}", c = inout(reg) crc, v = in(reg_byte) value, options(pure, nomem, nostack)) };
    crc
}

/// Advances a raw CRC-32C register (start with `!0`, invert at the end), like `crc32c::update`.
/// The caller has checked `hw::sse42()`.
pub fn update(crc: u32, data: &[u8]) -> u32 {
    let mut reg = crc;
    let mut rest = data;
    while rest.len() >= 3 * LONG {
        let (block, tail) = rest.split_at(3 * LONG);
        let (a, bc) = block.split_at(LONG);
        let (b, c) = bc.split_at(LONG);
        let (mut r0, mut r1, mut r2) = (reg as u64, 0u64, 0u64);
        // whole words with one load each (no bounds check per byte)
        for ((x, y), z) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0).zip(c.as_chunks::<8>().0) {
            r0 = crc32q(r0, u64::from_le_bytes(*x));
            r1 = crc32q(r1, u64::from_le_bytes(*y));
            r2 = crc32q(r2, u64::from_le_bytes(*z));
        }
        reg = shift(shift(r0 as u32) ^ r1 as u32) ^ r2 as u32;
        rest = tail;
    }
    let mut r = reg as u64;
    let (words, bytes) = rest.as_chunks::<8>();
    for w in words {
        r = crc32q(r, u64::from_le_bytes(*w));
    }
    let mut reg = r as u32;
    for &b in bytes {
        reg = crc32b(reg, b);
    }
    reg
}

/// Software and hardware agree on every length around the block sizes and on different start values.
pub fn selftest() -> bool {
    let mut state = 0x1234_5678_9ABC_DEF1u64;
    let data: alloc::vec::Vec<u8> = (0..4 * 3 * LONG + 40)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) as u8
        })
        .collect();
    let lengths = (0..70).chain(3 * LONG - 9..3 * LONG + 20).chain(6 * LONG - 5..6 * LONG + 11).chain([data.len()]);
    lengths.into_iter().all(|n| {
        let start = (n as u32).wrapping_mul(0x9E37_79B1);
        update(start, &data[..n]) == crate::crypto::crc32::crc32c_raw(start, &data[..n])
    }) && update(!0, b"123456789") ^ !0 == 0xE306_9283
}
