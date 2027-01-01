//! The journal of a journaled volume (the macOS default), as xnu's `vfs_journal` lays it out: a header sector and a
//! ring of transactions, each one or more block lists followed by the blocks. Numbers are in the byte order of the
//! machine that made it (`endian`). DerpOS writes one transaction at a time and empties the journal once the blocks
//! are in place, so no old copy is ever replayed over a block that has been given away.

use super::{Fork, Hfs, ROOT, be32, be64};
use crate::block::Result;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub(super) const JOURNALED: u32 = 0x2000;
const MAGIC: u32 = 0x4A4E_4C78;
const ENDIAN: u32 = 0x1234_5678;
// journal info block
const IN_VOLUME: u32 = 1;
const NEEDS_INIT: u32 = 4;
// block list flags: each block has a checksum; the first list of a transaction
pub(super) const CHECK_BLOCKS: u32 = 1;
pub(super) const FIRST_LIST: u32 = 2;
/// The biggest journal taken over: macOS makes them up to 512 MiB.
const MAX_SIZE: u64 = 1 << 30;
/// How much of a journaled block is read at a time.
pub(super) const PIECE: usize = 64 << 10;
pub(super) const BAD_JOURNAL: &str = "damaged HFS+ journal: let macOS or fsck.hfsplus repair the volume";
const BAD: &str = BAD_JOURNAL;

#[derive(Clone)]
pub(super) struct Journal {
    /// Where the journal lies on the volume, and its length, in bytes.
    pub(super) at: u64,
    pub(super) size: u64,
    /// The header's size; also the unit of block numbers and of everything in the ring.
    pub(super) unit: u64,
    pub(super) list_size: u64,
    pub(super) little: bool,
    sequence: u32,
    pub(super) start: u64,
    pub(super) end: u64,
    /// The journal info block, as a block number of the volume.
    info: u32,
    /// Never set up: there is no header yet.
    pub(super) fresh: bool,
}

pub(super) fn add_to_checksum(sum: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(sum, |sum, &b| (sum << 8) ^ sum.wrapping_add(u32::from(b)))
}

fn checksum(bytes: &[u8]) -> u32 {
    !add_to_checksum(0, bytes)
}

pub(super) fn get32(b: &[u8], at: usize, little: bool) -> Result<u32> {
    let bytes = b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap();
    Ok(if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
}

pub(super) fn get64(b: &[u8], at: usize, little: bool) -> Result<u64> {
    let bytes = b.get(at..at + 8).ok_or(BAD)?.try_into().unwrap();
    Ok(if little { u64::from_le_bytes(bytes) } else { u64::from_be_bytes(bytes) })
}

fn put32(b: &mut [u8], at: usize, value: u32, little: bool) {
    b[at..at + 4].copy_from_slice(&if little { value.to_le_bytes() } else { value.to_be_bytes() });
}

fn put64(b: &mut [u8], at: usize, value: u64, little: bool) {
    b[at..at + 8].copy_from_slice(&if little { value.to_le_bytes() } else { value.to_be_bytes() });
}

impl Journal {
    /// Is there a transaction that has not reached its place?
    pub(super) fn pending(&self) -> bool {
        self.start != self.end
    }

    /// The blocks of the volume (first, end) the journal and its info block take.
    pub(super) fn areas(&self, block_size: u64) -> [(u64, u64); 2] {
        let info = u64::from(self.info);
        [(self.at / block_size, (self.at + self.size).div_ceil(block_size)), (info, info + 1)]
    }

    pub(super) fn header(&self) -> Vec<u8> {
        let mut out = alloc::vec![0u8; self.unit as usize];
        let little = self.little;
        put32(&mut out, 0, MAGIC, little);
        put32(&mut out, 4, ENDIAN, little);
        put64(&mut out, 8, self.start, little);
        put64(&mut out, 16, self.end, little);
        put64(&mut out, 24, self.size, little);
        put32(&mut out, 32, self.list_size as u32, little);
        put32(&mut out, 40, self.unit as u32, little);
        put32(&mut out, 44, self.sequence, little);
        let sum = checksum(&out[..44]);
        put32(&mut out, 36, sum, little);
        out
    }

    /// The position in the ring `length` bytes after `at`.
    pub(super) fn advance(&self, at: u64, length: u64) -> u64 {
        self.unit + (at - self.unit + length) % (self.size - self.unit)
    }

    /// Bytes from `at` to the end of the file, before the ring goes on behind the header.
    fn run(&self, at: u64) -> u64 {
        self.size - at
    }
}

impl Hfs {
    /// Reads the journal of a journaled volume. Nothing is written: a journal that was never set up (a freshly made
    /// volume) is marked as `fresh`, for `init_journal`.
    pub(super) fn open_journal(&self) -> Result<Journal> {
        let info = be32(&self.header, 12)?;
        if info == 0 || u64::from(info) >= self.total_blocks {
            return Err(BAD);
        }
        let mut block = [0u8; 512];
        self.read_at_volume(u64::from(info) * self.block_size, &mut block)?;
        let (flags, at, size) = (be32(&block, 0)?, be64(&block, 36)?, be64(&block, 44)?);
        if flags & !NEEDS_INIT != IN_VOLUME {
            return Err("HFS+: the journal is on another device: read only");
        }
        let volume = self.total_blocks * self.block_size;
        if at % 512 != 0
            || size % 512 != 0
            || !(64 << 10..=MAX_SIZE).contains(&size)
            || at.checked_add(size).is_none_or(|e| e > volume)
        {
            return Err(BAD);
        }
        let mut journal = Journal {
            at,
            size,
            unit: 512,
            list_size: 4096,
            little: true,
            sequence: 0,
            start: 512,
            end: 512,
            info,
            fresh: flags & NEEDS_INIT != 0,
        };
        if journal.fresh {
            return Ok(journal);
        }
        let mut head = [0u8; 512];
        self.volume.read(at / 512, &mut head)?;
        journal.little = get32(&head, 4, true)? == ENDIAN;
        let little = journal.little;
        let sum = get32(&head, 36, little)?;
        let mut zeroed = head;
        zeroed[36..40].fill(0);
        if get32(&head, 0, little)? != MAGIC || get32(&head, 4, little)? != ENDIAN || checksum(&zeroed[..44]) != sum {
            return Err(BAD);
        }
        journal.start = get64(&head, 8, little)?;
        journal.end = get64(&head, 16, little)?;
        journal.list_size = u64::from(get32(&head, 32, little)?);
        journal.unit = u64::from(get32(&head, 40, little)?);
        journal.sequence = get32(&head, 44, little)?;
        let unit = journal.unit;
        let position = |p: u64| p >= unit && p < size && p % unit == 0;
        if !(512..=4096).contains(&unit)
            || !unit.is_power_of_two()
            || get64(&head, 24, little)? != size
            || size % unit != 0
            || at % unit != 0
            || journal.list_size < 512
            || journal.list_size > (size / 4).min(1 << 20)
            || journal.list_size % unit != 0
            || !position(journal.start)
            || !position(journal.end)
        {
            return Err(BAD);
        }
        Ok(journal)
    }

    /// The journal area holds neither a volume header nor a file of the file system, as far as the volume header
    /// says: what may be written before the trees can be trusted.
    pub(super) fn journal_apart(&self, journal: &Journal) -> Result<()> {
        let [(first, end), (info, _)] = journal.areas(self.block_size);
        let alternate = (self.volume.sectors - 2) * 512 / self.block_size;
        let mut taken = alloc::vec![
            (0, 1536u64.div_ceil(self.block_size)),
            ((self.total_blocks * self.block_size - 1024) / self.block_size, self.total_blocks),
            (alternate, alternate + 1),
            (info, info + 1),
        ];
        for fork in [112, 192, 272, 352, 432] {
            for &(start, count) in &Fork::read(&self.header, fork)?.extents {
                taken.push((u64::from(start), u64::from(start) + u64::from(count)));
            }
        }
        if end > self.total_blocks || taken.iter().any(|&(a, b)| first < b && end > a) {
            return Err(BAD);
        }
        Ok(())
    }

    /// Sets up a fresh journal, only where the volume's own files `.journal` and `.journal_info_block` lie. Called
    /// once everything else of the volume has been checked.
    pub(super) fn init_journal(&mut self) -> Result<()> {
        let Some(mut journal) = self.journal.clone().filter(|j| j.fresh) else { return Ok(()) };
        let fork_of = |hfs: &Hfs, name: &str| -> Result<Fork> {
            let found = hfs.child(ROOT, name)?.ok_or(BAD)?;
            Fork::read(&found.data, 88)
        };
        let (ring, info) = (fork_of(self, ".journal")?, fork_of(self, ".journal_info_block")?);
        let one = |fork: &Fork| fork.extents.first().filter(|_| fork.extents.len() == 1).copied().ok_or(BAD);
        let ((start, count), (info_start, _)) = (one(&ring)?, one(&info)?);
        if u64::from(start) * self.block_size != journal.at
            || u64::from(count) * self.block_size < journal.size
            || info_start != journal.info
        {
            return Err(BAD);
        }
        self.volume.write(journal.at / 512, &journal.header())?;
        self.volume.flush()?;
        let lba = u64::from(journal.info) * self.block_size / 512;
        let mut block = [0u8; 512];
        self.volume.read(lba, &mut block)?;
        block[0..4].copy_from_slice(&IN_VOLUME.to_be_bytes());
        self.volume.write(lba, &block)?;
        self.volume.flush()?;
        journal.fresh = false;
        self.journal = Some(journal);
        Ok(())
    }

    pub(super) fn ring_read(&self, journal: &Journal, at: u64, out: &mut [u8]) -> Result<()> {
        let first = (journal.run(at).min(out.len() as u64)) as usize;
        let (head, tail) = out.split_at_mut(first);
        self.volume.read((journal.at + at) / 512, head)?;
        if !tail.is_empty() {
            self.volume.read((journal.at + journal.unit) / 512, tail)?;
        }
        Ok(())
    }

    fn ring_write(&self, journal: &Journal, at: u64, data: &[u8]) -> Result<()> {
        let (head, tail) = data.split_at((journal.run(at).min(data.len() as u64)) as usize);
        self.volume.write((journal.at + at) / 512, head)?;
        if !tail.is_empty() {
            self.volume.write((journal.at + journal.unit) / 512, tail)?;
        }
        Ok(())
    }

    /// The block list at `at`, if it is whole.
    pub(super) fn list_at(&self, journal: &Journal, at: u64) -> Result<Option<Vec<u8>>> {
        let mut list = alloc::vec![0u8; journal.list_size as usize];
        self.ring_read(journal, at, &mut list)?;
        let sum = get32(&list, 8, journal.little)?;
        let mut first = [0u8; 32];
        first.copy_from_slice(&list[..32]);
        first[8..12].fill(0);
        Ok((checksum(&first) == sum).then_some(list))
    }

    /// Refuses a change that does not fit into the journal, before anything of it is on the disk.
    pub(super) fn journal_fits(&self) -> Result<()> {
        let Some(journal) = &self.journal else { return Ok(()) };
        // at worst each sector is a unit of its own; two headers' sectors are still to come
        let need = (self.overlay.len() as u64 + 2) * journal.unit;
        let lists = need / journal.unit / (journal.list_size / 16 - 2) + 1;
        if need + lists * journal.list_size + 2 * journal.unit > journal.size {
            return Err("HFS+: this change is too large for the journal");
        }
        Ok(())
    }

    /// Writes sectors, neighbouring ones in one go.
    pub(super) fn write_sectors(&self, sectors: &BTreeMap<u64, Vec<u8>>) -> Result<()> {
        let mut run: Vec<u8> = Vec::new();
        let mut first = 0;
        for (&sector, bytes) in sectors {
            if !run.is_empty() && (sector != first + run.len() as u64 / 512 || run.len() >= 64 << 10) {
                self.volume.write(first, &run)?;
                run.clear();
            }
            if run.is_empty() {
                first = sector;
            }
            run.extend_from_slice(bytes);
        }
        if !run.is_empty() {
            self.volume.write(first, &run)?;
        }
        Ok(())
    }

    /// The changed sectors as blocks of the journal's unit: (block number, content), neighbours joined.
    fn journal_blocks(&self, journal: &Journal, sectors: &BTreeMap<u64, Vec<u8>>) -> Result<Vec<(u64, Vec<u8>)>> {
        let per = journal.unit / 512;
        let mut out: Vec<(u64, Vec<u8>)> = Vec::new();
        for (&sector, _) in sectors {
            let number = sector / per;
            if out.last().is_some_and(|(n, data)| number < n + data.len() as u64 / journal.unit) {
                continue;
            }
            let mut data = alloc::vec![0u8; journal.unit as usize];
            self.volume.read(number * per, &mut data)?;
            for (i, part) in data.chunks_mut(512).enumerate() {
                if let Some(new) = sectors.get(&(number * per + i as u64)) {
                    part.copy_from_slice(new);
                }
            }
            match out.last_mut() {
                Some((n, run)) if *n + run.len() as u64 / journal.unit == number && run.len() < 64 << 10 => {
                    run.extend_from_slice(&data);
                }
                _ => out.push((number, data)),
            }
        }
        Ok(out)
    }

    /// Writes one transaction of these sectors to the empty journal and says so in its header. After this the change
    /// is certain: the caller puts the sectors in place and calls `journal_done`. An error leaves the volume as it was.
    pub(super) fn journal_write(&mut self, sectors: &BTreeMap<u64, Vec<u8>>) -> Result<()> {
        let mut journal = self.journal.clone().ok_or(BAD)?;
        if journal.pending() {
            return Err(BAD);
        }
        let little = journal.little;
        let blocks = self.journal_blocks(&journal, sectors)?;
        let per_list = (journal.list_size as usize / 16 - 1).min(usize::from(u16::MAX)) - 1;
        let mut out = Vec::new();
        for chunk in blocks.chunks(per_list) {
            let mut list = alloc::vec![0u8; journal.list_size as usize];
            let max = (journal.list_size / 16 - 1) as u16;
            let count = chunk.len() as u16 + 1;
            for (at, value) in [(0, max), (2, count)] {
                list[at..at + 2].copy_from_slice(&if little { value.to_le_bytes() } else { value.to_be_bytes() });
            }
            let used: usize = chunk.iter().map(|b| b.1.len()).sum::<usize>() + list.len();
            put32(&mut list, 4, used as u32, little);
            for (i, (number, data)) in chunk.iter().enumerate() {
                let entry = 32 + i * 16;
                put64(&mut list, entry, *number, little);
                put32(&mut list, entry + 8, data.len() as u32, little);
            }
            let sum = checksum(&list[..32]);
            put32(&mut list, 8, sum, little);
            out.extend_from_slice(&list);
            chunk.iter().for_each(|(_, data)| out.extend_from_slice(data));
        }
        // room for the header, and for one unit of zeros behind the end: no older list is found there
        if out.len() as u64 > journal.size - 2 * journal.unit {
            return Err("HFS+: this change is too large for the journal");
        }
        out.resize(out.len() + journal.unit as usize, 0);
        self.ring_write(&journal, journal.end, &out)?;
        self.volume.flush()?;
        journal.end = journal.advance(journal.end, out.len() as u64 - journal.unit);
        self.volume.write(journal.at / 512, &journal.header())?;
        self.volume.flush()?;
        self.journal = Some(journal);
        Ok(())
    }

    /// The blocks are in place: the journal is empty again.
    pub(super) fn journal_done(&mut self) -> Result<()> {
        let journal = self.journal.as_mut().ok_or(BAD)?;
        journal.start = journal.end;
        let header = journal.header();
        let lba = journal.at / 512;
        self.volume.write(lba, &header)?;
        self.volume.flush()
    }
}
