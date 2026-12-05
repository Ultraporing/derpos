//! CRC32C (Castagnoli): reflected polynomial 0x82F63B78.

const TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 { c >> 1 ^ 0x82F6_3B78 } else { c >> 1 };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Feeds more data into a running CRC. Start with `!0`, invert at the end.
pub fn update(crc: u32, data: &[u8]) -> u32 {
    data.iter().fold(crc, |c, &b| TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

pub fn crc32c(data: &[u8]) -> u32 {
    !update(!0, data)
}
