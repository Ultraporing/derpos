//! Feature masks, limits, byte helpers and directory record encoding.

use super::*;

// compat
pub(super) const HAS_JOURNAL: u32 = 0x4;
pub(super) const RESIZE_INODE: u32 = 0x10;
pub(super) const SPARSE_SUPER2: u32 = 0x200;
/// dir_prealloc, has_journal, ext_attr, resize_inode, dir_index,
/// sparse_super2, stable_inodes, orphan_file (only while empty, see ro_compat).
pub(super) const COMPAT_OK: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x200 | 0x800 | 0x1000;
// incompat
pub(super) const FILETYPE: u32 = 0x2;
pub(super) const EXTENTS_FEATURE: u32 = 0x40;
pub(super) const CSUM_SEED: u32 = 0x2000;
/// filetype, extents, 64bit, flex_bg, metadata_csum_seed.
pub(super) const INCOMPAT_OK: u32 = FILETYPE | EXTENTS_FEATURE | 0x80 | 0x200 | CSUM_SEED;
// ro_compat
pub(super) const GDT_CSUM: u32 = 0x10;
pub(super) const DIR_NLINK: u32 = 0x20;
pub(super) const METADATA_CSUM: u32 = 0x400;
/// sparse_super, large_file, huge_file, gdt_csum, dir_nlink, extra_isize,
/// metadata_csum.
pub(super) const RO_COMPAT_OK: u32 = 0x1 | 0x2 | 0x8 | GDT_CSUM | DIR_NLINK | 0x40 | METADATA_CSUM;

// group descriptor flags
pub(super) const INODE_UNINIT: u16 = 1;
pub(super) const BLOCK_UNINIT: u16 = 2;
pub(super) const INODE_ZEROED: u16 = 4;

// inode flags
pub(super) const IMMUTABLE: u32 = 0x10;
pub(super) const APPEND: u32 = 0x20;
pub(super) const INDEX: u32 = 0x1000;
pub(super) const HUGE_FILE: u32 = 0x40000;
pub(super) const EXTENTS: u32 = 0x80000;
/// compressed, encrypted, immutable, append-only, verity, EA inode, inline
/// data, casefold: inodes we never change.
pub(super) const FROZEN: u32 = 0x4 | 0x800 | IMMUTABLE | APPEND | 0x10_0000 | 0x20_0000 | 0x1000_0000 | 0x4000_0000;

pub(super) const MAX_WRITE: usize = 32 * 1024 * 1024;
pub(super) const MAX_DIR_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_LINKS: u16 = 64999;
pub(super) const ROOT: u32 = 2;
pub(super) const DAMAGED: &str = "damaged ext4: refusing to write";
pub(super) const CHECKSUM: &str = "ext4 checksum mismatch: refusing to write (run e2fsck)";
pub(super) const FULL: &str = "disk full";

pub(super) fn wr16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// A 32-bit value split into two 16-bit halves.
pub(super) fn split16(b: &[u8], lo: usize, hi: Option<usize>) -> u32 {
    rd16(b, lo) as u32 | hi.map_or(0, |h| (rd16(b, h) as u32) << 16)
}

pub(super) fn set_split16(b: &mut [u8], lo: usize, hi: Option<usize>, v: u32) {
    wr16(b, lo, v as u16);
    if let Some(h) = hi {
        wr16(b, h, (v >> 16) as u16);
    }
}

pub(super) fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xA001 } else { crc >> 1 };
        }
    }
    crc
}

pub(super) fn bit(map: &[u8], i: usize) -> bool {
    map[i / 8] & (1 << (i % 8)) != 0
}

pub(super) fn set_bit(map: &mut [u8], i: usize, on: bool) {
    if on {
        map[i / 8] |= 1 << (i % 8);
    } else {
        map[i / 8] &= !(1 << (i % 8));
    }
}

pub(super) fn record_size(name_length: usize) -> usize {
    (8 + name_length + 3) & !3
}

pub(super) fn put_record(block: &mut [u8], at: usize, length: usize, inode: u32, name: &[u8], kind: u8) {
    wr32(block, at, inode);
    wr16(block, at + 4, length as u16);
    block[at + 6] = name.len() as u8;
    block[at + 7] = kind;
    block[at + 8..at + 8 + name.len()].copy_from_slice(name);
}
