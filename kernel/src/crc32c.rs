//! CRC32C (Castagnoli): reflected polynomial 0x82F63B78.

/// Feeds more data into a running CRC. Start with `!0`, invert at the end.
pub fn update(crc: u32, data: &[u8]) -> u32 {
    if crate::hw::sse42() { crate::hw::crc32c::update(crc, data) } else { crate::crypto::crc32::crc32c_raw(crc, data) }
}

pub fn crc32c(data: &[u8]) -> u32 {
    !update(!0, data)
}
