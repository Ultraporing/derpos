//! The XFS log as Linux reads it: records of 512 byte blocks, each block stamped with the pass number, holding
//! operations. A transaction logs whole metadata buffers (recovery copies them back); an unmount record after it says
//! that nothing needs to be replayed.

use super::{Geometry, put32, put64};
use crate::block::Result;
use crate::xfs::Xfs;
use crate::xfs::log::Head;
use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

const MAGIC: u32 = 0xFEED_BABE;
/// Data bytes of one record.
const RECORD: usize = 32 * 1024;
const CLIENT_TRANSACTION: u8 = 0x69;
const CLIENT_LOG: u8 = 0xAA;
const START: u8 = 0x01;
const COMMIT: u8 = 0x02;
const UNMOUNT: u8 = 0x20;
const BUFFER_ITEM: u16 = 0x123C;

/// One operation of a record; the content of a structure is borrowed, not copied a second time.
struct Op<'a> {
    client: u8,
    flags: u8,
    data: Cow<'a, [u8]>,
}

pub struct Log<'a> {
    fs: &'a Xfs,
    geo: &'a Geometry,
    start: u64,
    blocks: u64,
    tid: u32,
}

impl<'a> Log<'a> {
    pub fn new(fs: &'a Xfs, geo: &'a Geometry) -> Result<Log<'a>> {
        let start = fs.block_offset(geo.log_start)?;
        let blocks = geo.log_blocks as u64 * fs.block_size / 512;
        Ok(Log { fs, geo, start, blocks, tid: crate::clock::unix_time() as u32 | 1 })
    }

    /// Writes one record at the head and moves it. `tail` is the oldest record still needed (this one if `None`).
    fn record(&self, head: &mut Head, tail: Option<u64>, ops: &[Op<'_>]) -> Result<u64> {
        let mut data = Vec::new();
        for op in ops {
            data.extend_from_slice(&self.tid.to_be_bytes());
            data.extend_from_slice(&(op.data.len() as u32).to_be_bytes());
            data.extend_from_slice(&[op.client, op.flags, 0, 0]);
            data.extend_from_slice(&op.data);
        }
        // header and data together fill whole log sectors
        let sector = self.geo.log_sector / 512;
        let total = (1 + data.len().div_ceil(512)).next_multiple_of(sector);
        if total as u64 >= self.blocks || data.len() > RECORD {
            return Err("XFS: the log is too small");
        }
        data.resize((total - 1) * 512, 0);
        let mut header = alloc::vec![0u8; 512];
        let lsn = (head.cycle as u64) << 32 | head.block;
        put32(&mut header, 0, MAGIC);
        put32(&mut header, 4, head.cycle);
        put32(&mut header, 8, 2); // log version
        put32(&mut header, 12, data.len() as u32);
        put64(&mut header, 16, lsn);
        put64(&mut header, 24, tail.unwrap_or(lsn));
        put32(&mut header, 36, head.previous as u32);
        put32(&mut header, 40, ops.len() as u32);
        put32(&mut header, 300, 1); // written by Linux on a little endian machine
        header[304..320].copy_from_slice(&self.geo.log_uuid);
        put32(&mut header, 320, RECORD as u32);
        // the first word of every block moves into the header and the pass number takes its place
        for (i, block) in data.chunks_mut(512).enumerate() {
            header[44 + i * 4..48 + i * 4].copy_from_slice(&block[..4]);
            let wrapped = head.block + 1 + i as u64 >= self.blocks;
            put32(block, 0, head.cycle + u32::from(wrapped));
        }
        // the checksum covers the header as its structure in Linux is long (328 bytes) and the data as on disk
        let crc = !crate::crc32c::update(crate::crc32c::update(!0, &header[..328]), &data);
        header[32..36].copy_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&data);
        let first = (total as u64).min(self.blocks - head.block) as usize * 512;
        self.fs.write_raw(self.start + head.block * 512, &header[..first])?;
        if first < header.len() {
            self.fs.write_raw(self.start, &header[first..])?;
        }
        head.previous = head.block;
        head.block += total as u64;
        if head.block >= self.blocks {
            head.block -= self.blocks;
            head.cycle += 1;
        }
        Ok(lsn)
    }

    /// What a structure is (`XFS_BLFT_*`), so that recovery checks it with the right verifier.
    fn buffer_type(data: &[u8]) -> u16 {
        match &data[..4] {
            b"AB3B" | b"AB3C" | b"IAB3" | b"FIB3" | b"RMB3" | b"R3FC" | b"BMA3" => 4,
            b"XAGF" => 5,
            b"XAFL" => 6,
            b"XAGI" => 7,
            b"XDB3" => 10,
            b"XDD3" => 11,
            b"XDF3" => 12,
            b"XFSB" => 18,
            [b'I', b'N', ..] => 8,
            // the hash tree blocks have their magic further in
            _ => match data[8..10] {
                [0x3D, 0xF1] => 13,
                [0x3D, 0xFF] => 14,
                [0x3E, 0xBE] => 15,
                _ => 0,
            },
        }
    }

    /// The buffer item for one metadata structure: what and where, then its content. `typed` is false for a part of
    /// a structure, which recovery copies back unchecked.
    fn item(position: u64, data: &[u8], typed: bool) -> [Op<'_>; 2] {
        let words = (data.len() / 128).div_ceil(32);
        let mut format = Vec::new();
        let flags = if typed { Self::buffer_type(data) << 11 } else { 0 };
        for field in [BUFFER_ITEM, 2, flags, (data.len() / 512) as u16] {
            format.extend_from_slice(&field.to_le_bytes());
        }
        format.extend_from_slice(&(position / 512).to_le_bytes());
        format.extend_from_slice(&(words as u32).to_le_bytes());
        let mut bits = data.len() / 128;
        for _ in 0..words {
            let here = bits.min(32);
            format.extend_from_slice(&(u32::MAX >> (32 - here)).to_le_bytes());
            bits -= here;
        }
        [
            Op { client: CLIENT_TRANSACTION, flags: 0, data: format.into() },
            Op { client: CLIENT_TRANSACTION, flags: 0, data: data.into() },
        ]
    }

    /// Logs the new content of the structures as one transaction, in as many records as it takes.
    pub fn transaction(&self, head: &mut Head, changed: &[(u64, Vec<u8>)], pieces: &BTreeSet<u64>) -> Result<()> {
        let mut header = Vec::new();
        for field in [0x5452_414Eu32, 40, self.tid, changed.len() as u32] {
            header.extend_from_slice(&field.to_le_bytes());
        }
        let mut ops = alloc::vec![
            Op { client: CLIENT_TRANSACTION, flags: START, data: Cow::Borrowed(&[]) },
            Op { client: CLIENT_TRANSACTION, flags: 0, data: header.into() },
        ];
        let items = changed.iter().flat_map(|(position, data)| Self::item(*position, data, !pieces.contains(position)));
        ops.try_reserve_exact(2 * changed.len() + 1).map_err(|_| "out of memory")?;
        ops.extend(items);
        ops.push(Op { client: CLIENT_TRANSACTION, flags: COMMIT, data: Cow::Borrowed(&[]) });
        let (mut from, mut length, mut tail) = (0, 0, None);
        for i in 0..ops.len() {
            let size = 12 + ops[i].data.len();
            if length + size > RECORD - 4096 {
                let lsn = self.record(head, tail, &ops[from..i])?;
                tail.get_or_insert(lsn);
                (from, length) = (i, 0);
            }
            length += size;
        }
        self.record(head, tail, &ops[from..]).map(|_| ())
    }

    pub fn unmount(&self, head: &mut Head) -> Result<()> {
        let mark = [0x6E, 0x55, 0, 0, 0, 0, 0, 0];
        self.record(head, None, &[Op { client: CLIENT_LOG, flags: UNMOUNT, data: Cow::Borrowed(&mark) }]).map(|_| ())
    }
}
