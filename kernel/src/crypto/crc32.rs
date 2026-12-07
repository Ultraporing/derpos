//! CRC-32 (IEEE: zip, gzip, GPT) and CRC-32C (Castagnoli: ext4, btrfs, iSCSI),
//! both reflected, processed eight bytes at a time.

type Tables = [[u32; 256]; 8];

const fn tables(polynomial: u32) -> Tables {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { c >> 1 ^ polynomial } else { c >> 1 };
            bit += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut i = 0;
        while i < 256 {
            let c = t[n - 1][i];
            t[n][i] = c >> 8 ^ t[0][(c & 0xFF) as usize];
            i += 1;
        }
        n += 1;
    }
    t
}

static IEEE: Tables = tables(0xEDB8_8320);
static CASTAGNOLI: Tables = tables(0x82F6_3B78);

/// Advances the raw (not inverted) CRC register.
fn run(t: &Tables, mut crc: u32, data: &[u8]) -> u32 {
    let (chunks, rest) = data.as_chunks::<8>();
    for c in chunks {
        let v = u64::from_le_bytes(*c) ^ crc as u64;
        crc = 0;
        for (i, table) in t.iter().rev().enumerate() {
            crc ^= table[(v >> (8 * i)) as u8 as usize];
        }
    }
    for &b in rest {
        crc = crc >> 8 ^ t[0][(crc as u8 ^ b) as usize];
    }
    crc
}

/// CRC-32 of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

/// Continues a CRC-32: `crc32_update(crc32(a), b) == crc32(a ++ b)`.
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    // PCLMULQDQ folding for longer input when the CPU has it (`hw/crc32.rs`), the tables otherwise
    !crate::hw::crc32::update(!crc, data)
}

/// The raw CRC-32 register advanced with the tables only: the software twin of `hw::crc32::update`.
pub(crate) fn crc32_raw_soft(crc: u32, data: &[u8]) -> u32 {
    run(&IEEE, crc, data)
}

/// Advances a raw CRC-32C register (start with `!0`, invert at the end): what the file system drivers keep between calls.
pub fn crc32c_raw(crc: u32, data: &[u8]) -> u32 {
    run(&CASTAGNOLI, crc, data)
}

/// CRC-32C of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_update(0, data)
}

/// Continues a CRC-32C, like `crc32_update`.
pub fn crc32c_update(crc: u32, data: &[u8]) -> u32 {
    !run(&CASTAGNOLI, !crc, data)
}
