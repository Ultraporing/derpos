//! The jbd2 journal of an ext4 volume: its superblock and where its blocks are. All fields are big endian and come
//! from the disk, so every block number is checked before it is used.

mod log;
mod replay;

use super::{EXTENTS, Ext4, rd32};
use crate::block::Result;
use crate::crc32c;
use alloc::vec::Vec;

pub(super) use replay::replay;

const MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPERBLOCK_V1: u32 = 3;
const SUPERBLOCK_V2: u32 = 4;
const REVOKE: u32 = 5;

// incompat
const REVOKES: u32 = 1;
const BIT64: u32 = 2;
const CSUM_V2: u32 = 8;
const CSUM_V3: u32 = 0x10;

// descriptor tag flags
const ESCAPE: u32 = 1;
const SAME_UUID: u32 = 2;
const LAST_TAG: u32 = 8;

/// More than any mke2fs journal (4 GiB of 4 KiB blocks); bounds the work on damaged volumes.
const MAX_BLOCKS: u32 = 1 << 20;

const DAMAGED: &str = "damaged ext4 journal: run e2fsck or Linux";

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn header(b: &mut [u8], kind: u32, sequence: u32) {
    put32(b, 0, MAGIC);
    put32(b, 4, kind);
    put32(b, 8, sequence);
}

pub(super) struct Journal {
    /// (journal block, volume block, length), sorted; they cover 0..length of the journal without gaps.
    runs: Vec<(u32, u64, u32)>,
    /// Block 0 of the journal, the journal superblock.
    superblock: Vec<u8>,
    length: u32,
    first: u32,
    incompat: u32,
    /// Checksum seed (CSUM_V2 and CSUM_V3 only).
    seed: u32,
}

/// Volume block of block `n` of a file mapped the pre-ext4 way (0: a hole).
fn block_map(ext: &Ext4, map: &[u8; 60], n: u32) -> Result<u64> {
    let per = (ext.block_size / 4) as u64;
    let mut n = n as u64;
    if n < 12 {
        return Ok(rd32(map, n as usize * 4) as u64);
    }
    n -= 12;
    for level in 1..=3u32 {
        let span = per.pow(level);
        if n < span {
            let mut block = rd32(map, (11 + level as usize) * 4) as u64;
            for below in (0..level).rev() {
                if block == 0 {
                    break;
                }
                let data = ext.block(block)?;
                block = rd32(&data, (n / per.pow(below) % per) as usize * 4) as u64;
            }
            return Ok(block);
        }
        n -= span;
    }
    Ok(0)
}

impl Journal {
    /// Reads and checks the journal of inode `number`.
    pub(super) fn open(ext: &Ext4, number: u32) -> Result<Journal> {
        if number == 0 {
            return Err("external ext4 journal not supported");
        }
        let inode = ext.inode(number)?;
        let size_blocks = (inode.size / ext.block_size as u64).min(MAX_BLOCKS as u64) as u32;
        let locate = |n: u32| -> Result<(u64, u64)> {
            let (physical, run) = if inode.flags & EXTENTS != 0 {
                let (physical, run) = ext.map_block(&inode, n as u64)?;
                (physical.unwrap_or(0), run)
            } else {
                (block_map(ext, &inode.map, n)?, 1)
            };
            if physical == 0 || physical >= ext.blocks {
                return Err(DAMAGED);
            }
            Ok((physical, run.clamp(1, ext.blocks - physical)))
        };
        if size_blocks == 0 {
            return Err(DAMAGED);
        }
        let superblock = ext.block(locate(0)?.0)?;
        let kind = be32(&superblock, 4);
        if be32(&superblock, 0) != MAGIC || (kind != SUPERBLOCK_V1 && kind != SUPERBLOCK_V2) {
            return Err(DAMAGED);
        }
        let v2 = kind == SUPERBLOCK_V2;
        let feature = |at| if v2 { be32(&superblock, at) } else { 0 };
        let (incompat, ro_compat) = (feature(0x28), feature(0x2C));
        let checksums = incompat & (CSUM_V2 | CSUM_V3);
        if incompat & !(REVOKES | BIT64 | CSUM_V2 | CSUM_V3) != 0 || ro_compat != 0 || checksums == CSUM_V2 | CSUM_V3 {
            return Err("unsupported ext4 journal features (fast commit?): boot Linux once");
        }
        let (length, first) = (be32(&superblock, 0x10), be32(&superblock, 0x14));
        if be32(&superblock, 0x0C) as usize != ext.block_size
            || length > size_blocks
            || first == 0
            || length < 8
            || first > length - 8
        {
            return Err(DAMAGED);
        }
        if be32(&superblock, 0x20) != 0 {
            return Err("ext4 journal records an error: run e2fsck");
        }
        let mut runs: Vec<(u32, u64, u32)> = Vec::new();
        let mut at = 0;
        while at < length {
            let (physical, run) = locate(at)?;
            let n = run.min((length - at) as u64) as u32;
            let full = runs.len() >= 512; // mke2fs makes one or a few
            // a journal that uses a block twice would replay over itself
            if runs.iter().any(|r| physical < r.1 + r.2 as u64 && r.1 < physical + n as u64) {
                return Err(DAMAGED);
            }
            match runs.last_mut() {
                Some(last) if last.1 + last.2 as u64 == physical => last.2 += n,
                _ if full => return Err(DAMAGED),
                _ => runs.push((at, physical, n)),
            }
            at += n;
        }
        let mut journal = Journal { runs, superblock, length, first, incompat, seed: 0 };
        if checksums != 0 {
            if journal.superblock[0x50] != 4 || be32(&journal.superblock, 0xFC) != journal.superblock_sum() {
                return Err("ext4 journal superblock checksum mismatch: run e2fsck");
            }
            journal.seed = crc32c::update(!0, &journal.superblock[0x30..0x40]);
        }
        Ok(journal)
    }

    fn superblock_sum(&self) -> u32 {
        let mut copy = self.superblock[..1024].to_vec();
        put32(&mut copy, 0xFC, 0);
        crc32c::update(!0, &copy)
    }

    fn checksums(&self) -> bool {
        self.incompat & (CSUM_V2 | CSUM_V3) != 0
    }

    /// The volume block of a journal block.
    fn physical(&self, block: u32) -> Result<u64> {
        let i = self.runs.partition_point(|r| r.0 <= block);
        let &(start, physical, length) = self.runs.get(i.wrapping_sub(1)).ok_or(DAMAGED)?;
        if block - start >= length {
            return Err(DAMAGED);
        }
        Ok(physical + (block - start) as u64)
    }

    /// Is this volume block part of the journal?
    fn holds(&self, block: u64) -> bool {
        self.runs.iter().any(|r| block >= r.1 && block - r.1 < r.2 as u64)
    }

    /// The volume areas of the journal, as (start, end).
    pub(super) fn areas(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.runs.iter().map(|r| (r.1, r.1 + r.2 as u64))
    }

    /// Where the log starts; 0: nothing to replay.
    pub(super) fn start(&self) -> u32 {
        be32(&self.superblock, 0x1C)
    }

    fn sequence(&self) -> u32 {
        be32(&self.superblock, 0x18)
    }

    fn write(&self, ext: &Ext4, block: u32, data: &[u8]) -> Result<()> {
        ext.volume.write(self.physical(block)? * (ext.block_size / 512) as u64, data)
    }

    /// Writes the journal superblock with a new log start and sequence (not flushed).
    fn set_log(&mut self, ext: &Ext4, start: u32, sequence: u32) -> Result<()> {
        put32(&mut self.superblock, 0x18, sequence);
        put32(&mut self.superblock, 0x1C, start);
        if self.checksums() {
            let sum = self.superblock_sum();
            put32(&mut self.superblock, 0xFC, sum);
        }
        self.write(ext, 0, &self.superblock)
    }
}
