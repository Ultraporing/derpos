//! Whether an XFS log still holds changes. It is a ring of 512 byte blocks, each stamped with the number of the pass
//! it was written in; a clean unmount writes a record of its own as the last thing.

const MAGIC: u32 = 0xFEED_BABE;
const UNMOUNT: u8 = 0x20;
/// How far behind the found end a block of the current pass may still turn up after a crash (8 buffers of 256 KiB).
const IN_FLIGHT: u64 = 8 * 512 + 64;
/// The longest record with its headers.
const RECORD: u64 = 512 + 16;

type Block = [u8; 512];

fn be32(b: &Block, at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn pass(b: &Block) -> u32 {
    // a record header starts with the magic number, any other block with the pass
    if be32(b, 0) == MAGIC { be32(b, 4) } else { be32(b, 0) }
}

/// Where the next record goes, in a log that was closed cleanly.
#[derive(Clone, Copy, PartialEq)]
pub struct Head {
    pub block: u64,
    pub cycle: u32,
    /// The block of the last record.
    pub previous: u64,
}

/// `read` gives block `i` of the log, which has `blocks` blocks. Outer `None`: a read failed or the log is not one;
/// inner `None`: it holds changes that are not written yet.
pub fn head(blocks: u64, mut read: impl FnMut(u64) -> Option<Block>) -> Option<Option<Head>> {
    if blocks < 4 {
        return None;
    }
    let first = pass(&read(0)?);
    if first == 0 {
        return Some(None); // mkfs writes a first record
    }
    // the end (head): the first block that still belongs to the pass before
    let (mut low, mut high) = (0, blocks);
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        if pass(&read(middle)?) == first {
            low = middle;
        } else {
            high = middle;
        }
    }
    let head = high;
    // blocks of this pass behind the end: writes were under way
    for i in head..blocks.min(head + IN_FLIGHT) {
        if pass(&read(i)?) == first {
            return Some(None);
        }
    }
    // the last record before the end
    for back in 1..=RECORD.min(blocks) {
        let at = (head + blocks - back) % blocks;
        let header = read(at)?;
        if be32(&header, 0) != MAGIC {
            continue;
        }
        let (version, length, operations) = (be32(&header, 8), be32(&header, 12), be32(&header, 40));
        let headers = if version & 2 != 0 { be32(&header, 320).div_ceil(32768).max(1) as u64 } else { 1 };
        let end = (at + headers + (length as u64).div_ceil(512)) % blocks;
        if operations != 1 || end != head % blocks {
            return Some(None);
        }
        // the flags of the first operation; only the first four bytes of a block are replaced by the pass
        let clean = read((at + headers) % blocks)?[9] & UNMOUNT != 0;
        // a head at the very end is the start of the next pass
        let cycle = if head == blocks { first.checked_add(1)? } else { first };
        return Some(clean.then_some(Head { block: head % blocks, cycle, previous: at }));
    }
    Some(None)
}

pub fn selftest() -> bool {
    // a log of 64 blocks written up to `head`; the last record (two blocks) has `flags`
    let log = |head: u64, flags: u8, stray: u64| {
        move |i: u64| {
            let mut b = [0u8; 512];
            let now = 7u32;
            let written = i < head || i == stray;
            b[..4].copy_from_slice(&(if written { now } else { now - 1 }).to_be_bytes());
            if i + 2 == head {
                b[..4].copy_from_slice(&MAGIC.to_be_bytes());
                b[4..8].copy_from_slice(&now.to_be_bytes());
                b[8..12].copy_from_slice(&2u32.to_be_bytes());
                b[12..16].copy_from_slice(&20u32.to_be_bytes());
                b[40..44].copy_from_slice(&1u32.to_be_bytes());
            }
            if i + 1 == head {
                b[9] = flags;
            }
            Some(b)
        }
    };
    let clean = |read: &dyn Fn(u64) -> Option<Block>| head(64, read).map(|h| h.is_some());
    let at = |block, cycle, previous| Some(Some(Head { block, cycle, previous }));
    head(64, log(10, UNMOUNT, u64::MAX)) == at(10, 7, 8)
        && head(64, log(64, UNMOUNT, u64::MAX)) == at(0, 8, 62)
        && clean(&log(10, 0, u64::MAX)) == Some(false)
        && clean(&log(10, UNMOUNT, 14)) == Some(false)
        && clean(&|_| Some([0; 512])) == Some(false)
        && clean(&|_| None).is_none()
}
