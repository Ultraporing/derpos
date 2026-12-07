//! On-disk layout: constants, byte accessors, checksummed blocks and tree node format.

use super::*;

pub(super) const BS: usize = 4096;
pub(super) const SPB: u64 = 8; // sectors per block
pub(super) const HDR: usize = 32;
pub(super) const MAGIC: u32 = 0x4650_5244; // "DRPF"
pub(super) const FS_MAGIC: &[u8; 8] = b"DerpFS\0\0";
pub(super) const T_SUPER: u8 = 1;
pub(super) const T_NODE: u8 = 2;
pub(super) const T_BITMAP: u8 = 3;
pub(super) const BMB_BYTES: usize = BS - HDR;
pub(super) const BMB_BITS: u64 = BMB_BYTES as u64 * 8;
pub(super) const AREA0: u64 = 16;
pub(super) const MAX_HEIGHT: usize = 8;
pub(super) const MAX_PTRS: usize = (BS - HDR) / 32;
pub(super) const MAX_VALUE: usize = 1100;
pub(super) const INLINE_MAX: usize = 1024;
pub(super) const MAX_EXTENT: u64 = 256;
pub(super) const ROOT_OID: u64 = 256;
pub(super) const KIND_FILE: u16 = 1;
pub(super) const KIND_DIR: u16 = 2;
pub(super) const I_INODE: u64 = 1;
pub(super) const I_DIRENT: u64 = 2;
pub(super) const I_INLINE: u64 = 3;
pub(super) const I_EXTENT: u64 = 4;
pub(super) const OFF_MASK: u64 = 0x00FF_FFFF_FFFF_FFFF;
pub(super) const INODE_SIZE: usize = 48;
pub(super) const CACHE_SIZE: usize = 512;
pub(super) const MAX_BLOCKS: u64 = 1 << 34; // 64 TiB; the bitmaps must also fit in memory
pub(super) fn max_file() -> u64 {
    crate::mem::file_limit()
}

pub(super) const DISK_FULL: &str = "disk full";
pub(super) const NO_MEMORY: &str = "out of memory";
pub(super) const BAD_POINTER: &str = "damaged DerpFS volume (bad node pointer)";

/// (oid, type << 56 | offset), ordered unsigned.
pub(super) type Key = (u64, u64);
pub(super) type Block = [u8; BS];

pub(super) fn rd16(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

pub(super) fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub(super) fn rd64(b: &[u8], at: usize) -> u64 {
    rd32(b, at) as u64 | (rd32(b, at + 4) as u64) << 32
}

pub(super) fn wr16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn wr64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// A zeroed buffer, or an error instead of a panic when the heap is too small.
pub(super) fn zeroed<T: Clone + Default>(len: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| NO_MEMORY)?;
    v.resize(len, T::default());
    Ok(v)
}

/// Fills in the header and checksum of a metadata block.
pub(super) fn seal(b: &mut [u8], block: u64, generation: u64, kind: u8) {
    wr32(b, 0, MAGIC);
    wr32(b, 4, 0);
    wr64(b, 8, block);
    wr64(b, 16, generation);
    b[24] = kind;
    wr32(b, 28, 0);
    let crc = crc32c(b);
    wr32(b, 4, crc);
}

pub(super) fn block_ok(b: &[u8], block: u64, kind: u8) -> bool {
    // The checksum is computed with its own field set to 0.
    let crc = crc32c::update(crc32c::update(crc32c::update(!0, &b[..4]), &[0; 4]), &b[8..]);
    rd32(b, 0) == MAGIC && rd32(b, 4) == !crc && rd64(b, 8) == block && b[24] == kind
}

pub(super) fn mkkey(oid: u64, kind: u64, offset: u64) -> Key {
    (oid, kind << 56 | (offset & OFF_MASK))
}

pub(super) fn rdkey(b: &[u8], at: usize) -> Key {
    (rd64(b, at), rd64(b, at + 8))
}

pub(super) fn wrkey(b: &mut [u8], at: usize, k: Key) {
    wr64(b, at, k.0);
    wr64(b, at + 8, k.1);
}

// ---------------------------------------------------------------- tree nodes

pub(super) fn nitems(n: &[u8]) -> usize {
    rd16(n, 26)
}

pub(super) fn set_nitems(n: &mut [u8], v: usize) {
    wr16(n, 26, v as u16);
}

/// Offset of pointer `i` of an internal node.
pub(super) fn ptr_at(i: usize) -> usize {
    HDR + i * 32
}

/// (block, generation) of pointer `i`.
pub(super) fn child_of(n: &[u8], i: usize) -> (u64, u64) {
    (rd64(n, ptr_at(i) + 16), rd64(n, ptr_at(i) + 24))
}

pub(super) fn set_ptr(n: &mut [u8], i: usize, k: Key, child: u64, generation: u64) {
    wrkey(n, ptr_at(i), k);
    wr64(n, ptr_at(i) + 16, child);
    wr64(n, ptr_at(i) + 24, generation);
}

/// Checks that a node's records or pointers are well-formed.
pub(super) fn node_valid(n: &[u8], level: usize) -> bool {
    let count = nitems(n);
    if n[25] as usize != level {
        return false;
    }
    if level > 0 {
        return (1..=MAX_PTRS).contains(&count) && (1..count).all(|i| rdkey(n, ptr_at(i - 1)) < rdkey(n, ptr_at(i)));
    }
    let mut pos = HDR;
    let mut last = None;
    for _ in 0..count {
        if pos + 18 > BS {
            return false;
        }
        let len = rd16(n, pos + 16);
        if len > MAX_VALUE || pos + 18 + len > BS {
            return false;
        }
        // Strictly increasing keys.
        let key = rdkey(n, pos);
        if last.is_some_and(|l| l >= key) {
            return false;
        }
        last = Some(key);
        pos += 18 + len;
    }
    true
}

/// (byte offset, index, equal) of the first record with key >= k.
pub(super) fn leaf_find(n: &[u8], k: Key) -> (usize, usize, bool) {
    let (mut pos, mut i) = (HDR, 0);
    while i < nitems(n) {
        let key = rdkey(n, pos);
        if key >= k {
            return (pos, i, key == k);
        }
        pos += 18 + rd16(n, pos + 16);
        i += 1;
    }
    (pos, i, false)
}

pub(super) fn leaf_end(n: &[u8]) -> usize {
    (0..nitems(n)).fold(HDR, |pos, _| pos + 18 + rd16(n, pos + 16))
}

/// Last pointer whose key is <= k, or 0.
pub(super) fn ptr_find(n: &[u8], k: Key) -> usize {
    let mut i = 0;
    while i + 1 < nitems(n) && rdkey(n, ptr_at(i + 1)) <= k {
        i += 1;
    }
    i
}
