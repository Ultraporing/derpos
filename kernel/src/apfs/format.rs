//! What every APFS block shares (Apple File System Reference, "Objects"): little-endian fields, the Fletcher-64
//! checksum and the object header. Every on-disk value is untrusted.

use crate::block::Result;

pub const BAD: &str = "damaged APFS filesystem";

pub const TYPE_SUPERBLOCK: u32 = 1;
pub const TYPE_BTREE: u32 = 2;
pub const TYPE_BTREE_NODE: u32 = 3;
pub const TYPE_OMAP: u32 = 0x0B;
pub const TYPE_VOLUME: u32 = 0x0D;
pub const TYPE_FSTREE: u32 = 0x0E;

fn bytes<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N]> {
    let end = at.checked_add(N).ok_or(BAD)?;
    b.get(at..end).and_then(|s| s.try_into().ok()).ok_or(BAD)
}
pub fn le16(b: &[u8], at: usize) -> Result<u16> {
    bytes(b, at).map(u16::from_le_bytes)
}
pub fn le32(b: &[u8], at: usize) -> Result<u32> {
    bytes(b, at).map(u32::from_le_bytes)
}
pub fn le64(b: &[u8], at: usize) -> Result<u64> {
    bytes(b, at).map(u64::from_le_bytes)
}

/// The Fletcher-64 variant of APFS over a whole block without its first eight bytes, compared with those.
pub fn checksum_ok(block: &[u8]) -> bool {
    const MOD: u64 = 0xFFFF_FFFF;
    let Some((stored, data)) = block.split_first_chunk::<8>() else { return false };
    let (mut low, mut high) = (0u64, 0u64);
    for word in data.chunks_exact(4) {
        low = (low + u64::from(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))) % MOD;
        high = (high + low) % MOD;
    }
    let first = MOD - (low + high) % MOD;
    let second = MOD - (low + first) % MOD;
    u64::from_le_bytes(*stored) == first | second << 32
}

/// The header at the start of an object (`obj_phys_t`).
pub struct Header {
    pub oid: u64,
    pub xid: u64,
    /// Without the storage class flags.
    pub kind: u32,
    pub subtype: u32,
}

impl Header {
    pub fn read(block: &[u8]) -> Result<Header> {
        Ok(Header {
            oid: le64(block, 8)?,
            xid: le64(block, 16)?,
            kind: le32(block, 24)? & 0xFFFF,
            subtype: le32(block, 28)? & 0xFFFF,
        })
    }
}
