//! Name and inode value helpers.

use super::*;

pub(super) fn inode_value(kind: u16, size: u64, parent: u64, generation: u64) -> [u8; INODE_SIZE] {
    let mut v = [0u8; INODE_SIZE];
    wr16(&mut v, 0, kind);
    wr32(&mut v, 4, 1); // nlink
    wr64(&mut v, 8, size);
    wr64(&mut v, 16, parent);
    wr64(&mut v, 40, generation);
    v
}

pub(super) fn name_hash(name: &[u8]) -> u64 {
    let h = name.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
    h & 0x00FF_FFFF_FFFF_FFF8
}

/// 1..255 bytes, no control characters, not "." or "..". (&str is UTF-8.)
pub(super) fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && s != "." && s != ".." && !s.bytes().any(|c| c < 0x20 || c == 0x7F || c == b'/')
}
