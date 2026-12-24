//! The allocation file: one bit per block, the most significant bit of a byte first.

use super::{BAD, Hfs, be32};
use crate::block::Result;
use alloc::vec::Vec;

const CHUNK: u64 = 4096;
const FREE_BLOCKS: usize = 48;
const NEXT_ALLOCATION: usize = 52;
const FULL: &str = "no space left on the HFS+ volume";

impl Hfs {
    pub(super) fn free_blocks(&self) -> Result<u64> {
        Ok(u64::from(be32(&self.header, FREE_BLOCKS)?))
    }

    fn set_free_blocks(&mut self, value: u64) -> Result<()> {
        if value > self.total_blocks {
            return Err("damaged HFS+: free block count");
        }
        self.header[FREE_BLOCKS..FREE_BLOCKS + 4].copy_from_slice(&(value as u32).to_be_bytes());
        Ok(())
    }

    /// In range and not one of the areas that are never given away or back: boot blocks, volume headers and the
    /// files of the file system itself.
    fn check_extent(&self, start: u32, count: u32) -> Result<()> {
        let end = u64::from(start) + u64::from(count);
        let reserved = self.reserved.iter().any(|&(first, last)| u64::from(start) < last && end > first && count != 0);
        if count == 0 || end > self.total_blocks || reserved {
            return Err("damaged HFS+: an extent reaches into the file system's own blocks");
        }
        Ok(())
    }

    /// Flips the bits of an extent; all of them must have the other value.
    fn mark(&mut self, start: u32, count: u32, used: bool) -> Result<()> {
        let bitmap = self.bitmap.clone();
        let (mut block, end) = (u64::from(start), u64::from(start) + u64::from(count));
        while block < end {
            let first = block / 8;
            let length = ((end - 1) / 8 + 1 - first).min(CHUNK);
            let mut bytes = alloc::vec![0u8; length as usize];
            self.read_fork(&bitmap, first, &mut bytes)?;
            let stop = end.min((first + length) * 8);
            while block < stop {
                let (byte, mask) = ((block / 8 - first) as usize, 0x80u8 >> (block % 8));
                if (bytes[byte] & mask != 0) == used {
                    return Err("damaged HFS+: allocation file");
                }
                bytes[byte] ^= mask;
                block += 1;
            }
            self.write_fork(&bitmap, first, &bytes)?;
        }
        Ok(())
    }

    /// Runs of free blocks in `from..to`, ending early at one of `wanted` blocks.
    fn free_runs(&self, from: u64, to: u64, wanted: u64, runs: &mut Vec<(u64, u64)>) -> Result<bool> {
        let mut run: Option<u64> = None;
        let mut bytes = alloc::vec![0u8; CHUNK as usize];
        let mut block = from;
        let mut loaded = u64::MAX;
        while block < to {
            let first = block / 8 / CHUNK * CHUNK;
            if first != loaded {
                let length = (self.total_blocks.div_ceil(8) - first).min(CHUNK) as usize;
                self.read_fork(&self.bitmap, first, &mut bytes[..length])?;
                loaded = first;
            }
            let byte = bytes[(block / 8 - first) as usize];
            // whole bytes of used blocks at once
            if byte == 0xFF && run.is_none() {
                block = (block / 8 + 1) * 8;
                continue;
            }
            let reserved = self.reserved.iter().any(|&(a, b)| block >= a && block < b);
            if byte & (0x80 >> (block % 8)) == 0 && !reserved {
                let start = *run.get_or_insert(block);
                if block + 1 - start == wanted {
                    runs.clear();
                    runs.push((start, wanted));
                    return Ok(true);
                }
            } else if let Some(start) = run.take() {
                push_run(runs, (start, block - start));
            }
            block += 1;
        }
        if let Some(start) = run {
            push_run(runs, (start, to - start));
        }
        Ok(false)
    }

    /// Takes `count` blocks: one piece if there is one (looked for from `hint` on), else the longest pieces.
    pub(super) fn allocate(&mut self, count: u64, hint: u32) -> Result<Vec<(u32, u32)>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let free = self.free_blocks()?;
        if count > free || count > u64::from(u32::MAX) {
            return Err(FULL);
        }
        let next = if hint != 0 { hint } else { be32(&self.header, NEXT_ALLOCATION)? };
        let from = u64::from(next).min(self.total_blocks);
        let mut runs = Vec::new();
        if !self.free_runs(from, self.total_blocks, count, &mut runs)?
            && !self.free_runs(0, self.total_blocks, count, &mut runs)?
        {
            // the second pass saw the whole volume, `runs` may hold pieces of the first twice
            runs.clear();
            self.free_runs(0, self.total_blocks, count, &mut runs)?;
            runs.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        }
        let mut out = Vec::new();
        let mut left = count;
        for (start, length) in runs {
            let take = length.min(left);
            out.push((start as u32, take as u32));
            left -= take;
            if left == 0 {
                break;
            }
        }
        if left != 0 {
            return Err(FULL);
        }
        out.sort_unstable();
        for &(start, length) in &out {
            self.check_extent(start, length)?;
            self.mark(start, length, true)?;
        }
        self.set_free_blocks(free - count)?;
        let (start, length) = out[out.len() - 1];
        self.header[NEXT_ALLOCATION..NEXT_ALLOCATION + 4].copy_from_slice(&start.saturating_add(length).to_be_bytes());
        Ok(out)
    }

    /// Gives blocks back. Only called at the end of an operation (txn.rs), so nothing that was freed is used again
    /// while the old metadata still points at it.
    pub(super) fn release(&mut self, extents: &[(u32, u32)]) -> Result<()> {
        for &(start, count) in extents {
            self.check_extent(start, count)?;
            self.mark(start, count, false)?;
            let free = self.free_blocks()?.checked_add(u64::from(count)).ok_or(BAD)?;
            self.set_free_blocks(free)?;
        }
        Ok(())
    }

    /// Writes `data` into blocks that are free until the operation ends; the rest of the last block is zero.
    pub(super) fn write_blocks(&self, extents: &[(u32, u32)], data: &[u8]) -> Result<()> {
        let mut at = 0usize;
        let mut buffer = alloc::vec![0u8; 64 << 10];
        for &(start, count) in extents {
            let mut offset = u64::from(start) * self.block_size;
            let mut left = u64::from(count) * self.block_size;
            while left != 0 {
                let here = left.min(buffer.len() as u64) as usize;
                let take = here.min(data.len() - at);
                buffer[..take].copy_from_slice(&data[at..at + take]);
                buffer[take..here].fill(0);
                self.volume.write(offset / 512, &buffer[..here])?;
                at += take;
                offset += here as u64;
                left -= here as u64;
            }
        }
        Ok(())
    }

    pub(super) fn zero_blocks(&self, start: u32, count: u32) -> Result<()> {
        self.write_blocks(&[(start, count)], &[])
    }
}

/// Keeps the list short on a volume with very many small holes.
fn push_run(runs: &mut Vec<(u64, u64)>, run: (u64, u64)) {
    runs.push(run);
    if runs.len() >= 8192 {
        runs.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        runs.truncate(4096);
    }
}
