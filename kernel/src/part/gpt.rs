//! Strict reading and crash safe writing of a GPT (`install --migrate`), and the fallback to the backup table when
//! the primary one is damaged. The disk is hostile input: every field is checked before it is used, and a table that
//! is not exactly as expected is not changed.
//!
//! A change writes one copy (entries, then header, then a flush) before the other one, the source of truth last: at
//! any moment at least one copy is complete and passes its checksums. All sector numbers are the disk's own.

use crate::block::{BlockDevice, Result};
use crate::crypto::crc32::crc32;
use alloc::vec::Vec;

const ENTRY: usize = 128;
const HEADER: usize = 92;
/// Sector of the protective MBR's copy of the primary header.
const PRIMARY: u64 = 1;
const REFUSED: &str = "unexpected partition table, nothing is changed";

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    le32(b, at) as u64 | (le32(b, at + 4) as u64) << 32
}

/// One of the two copies, with every check of its header and entries passed.
#[derive(Clone, PartialEq, Eq)]
struct Half {
    lba: u64,
    other: u64,
    table_lba: u64,
    first_usable: u64,
    last_usable: u64,
    guid: [u8; 16],
    count: usize,
    entries: Vec<u8>,
}

fn table_sectors(count: usize, sector: usize) -> u64 {
    (count * ENTRY).div_ceil(sector) as u64
}

/// The header at `lba` and the entries it names, if both are well formed and their checksums fit.
fn half(dev: &dyn BlockDevice, lba: u64) -> Option<Half> {
    let size = dev.sector_size();
    let total = dev.sector_count();
    if !(512..=4096).contains(&size) || !size.is_power_of_two() || lba == 0 || lba >= total {
        return None;
    }
    let mut h = alloc::vec![0u8; size];
    dev.read(lba, &mut h).ok()?;
    if &h[..8] != b"EFI PART" || le32(&h, 8) != 0x0001_0000 || le32(&h, 12) as usize != HEADER || le32(&h, 20) != 0 {
        return None;
    }
    let stored = le32(&h, 16);
    h[16..20].fill(0);
    let (current, other) = (le64(&h, 24), le64(&h, 32));
    let (first_usable, last_usable, table_lba) = (le64(&h, 40), le64(&h, 48), le64(&h, 72));
    let (count, entry) = (le32(&h, 80) as usize, le32(&h, 84) as usize);
    if crc32(&h[..HEADER]) != stored || current != lba || entry != ENTRY || !(128..=1024).contains(&count) {
        return None;
    }
    let sectors = table_sectors(count, size);
    let table_end = table_lba.checked_add(sectors)?;
    let placed = if lba == PRIMARY {
        table_lba == 2 && table_end <= first_usable && other < total && other > last_usable.checked_add(sectors)?
    } else {
        other == PRIMARY && table_lba > last_usable && table_end <= lba && first_usable >= 2 + sectors
    };
    if !placed || first_usable > last_usable {
        return None;
    }
    let mut table = alloc::vec![0u8; sectors as usize * size];
    dev.read(table_lba, &mut table).ok()?;
    table.truncate(count * ENTRY);
    if crc32(&table) != le32(&h, 88) {
        return None;
    }
    let guid = h[56..72].try_into().ok()?;
    Some(Half { lba, other, table_lba, first_usable, last_usable, guid, count, entries: table })
}

/// A header whose own checksum and entry checksum fit, whatever else it says. Such a copy that `half` does not take
/// is not damaged but laid out in a way that is not known here: it is read, never rewritten.
fn intact(dev: &dyn BlockDevice, lba: u64) -> bool {
    let size = dev.sector_size();
    let mut h = alloc::vec![0u8; size];
    if !(512..=4096).contains(&size) || lba >= dev.sector_count() || dev.read(lba, &mut h).is_err() {
        return false;
    }
    let length = le32(&h, 12) as usize;
    if &h[..8] != b"EFI PART" || !(HEADER..=size).contains(&length) {
        return false;
    }
    let stored = le32(&h, 16);
    h[16..20].fill(0);
    if crc32(&h[..length]) != stored {
        return false;
    }
    let bytes = (le32(&h, 80) as u64).saturating_mul(le32(&h, 84) as u64);
    if bytes > 1 << 20 {
        return true; // too large to check, so it is left alone
    }
    let mut table = alloc::vec![0u8; (bytes as usize).div_ceil(size) * size];
    if !table.is_empty() && dev.read(le64(&h, 72), &mut table).is_err() {
        return false;
    }
    crc32(&table[..bytes as usize]) == le32(&h, 88)
}

/// Where the backup header of this disk can be: where a readable primary header says, else in the last sector.
fn backup_places(dev: &dyn BlockDevice) -> [Option<u64>; 2] {
    let mut h = alloc::vec![0u8; dev.sector_size()];
    let named = (dev.read(PRIMARY, &mut h).is_ok() && &h[..8] == b"EFI PART").then(|| le64(&h, 32));
    let last = dev.sector_count().checked_sub(1);
    [named, last.filter(|&l| named != Some(l))]
}

fn backup_half(dev: &dyn BlockDevice) -> Option<Half> {
    backup_places(dev).into_iter().flatten().filter(|&l| l > PRIMARY).find_map(|l| half(dev, l))
}

/// The table to read instead of a damaged primary one: (table sector, entry count) of a valid backup.
pub(super) fn fallback(dev: &dyn BlockDevice) -> Option<(u64, usize)> {
    if half(dev, PRIMARY).is_some() || intact(dev, PRIMARY) {
        return None;
    }
    backup_half(dev).map(|b| (b.table_lba, b.count))
}

/// The protective MBR: one entry of type 0xEE and nothing else (a hybrid MBR is not touched).
fn protective(dev: &dyn BlockDevice) -> Result<()> {
    let mut s = alloc::vec![0u8; dev.sector_size()];
    dev.read(0, &mut s)?;
    let used: Vec<&[u8]> = s[446..510].chunks(16).filter(|e| e.iter().any(|&b| b != 0)).collect();
    if s[510..512] != [0x55, 0xAA] || used.len() != 1 || used[0][4] != 0xEE || le32(used[0], 8) != 1 {
        return Err("the disk has no plain GPT (protective MBR), nothing is changed");
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub kind: [u8; 16],
    pub unique: [u8; 16],
    pub first: u64,
    pub last: u64,
    pub attributes: u64,
    pub name: [u16; 36],
}

impl Entry {
    pub fn named(&self, name: &str) -> bool {
        let mut text = self.name.iter().copied().take_while(|&u| u != 0);
        name.encode_utf16().all(|u| text.next() == Some(u)) && text.next().is_none()
    }

    pub fn set_name(&mut self, name: &str) {
        self.name = [0; 36];
        for (to, unit) in self.name.iter_mut().zip(name.encode_utf16()) {
            *to = unit;
        }
    }
}

pub struct Table {
    sector: usize,
    source: Half,
    other_lba: u64,
    other_table: u64,
    /// The primary copy was damaged, the backup is used.
    from_backup: bool,
    /// What is wrong with the copy that is not used, if something is.
    pub damaged: Option<&'static str>,
}

impl Table {
    /// Reads the table of `dev`. The primary copy wins when it is valid; a damaged one is replaced by the backup.
    pub fn load(dev: &dyn BlockDevice) -> Result<Table> {
        protective(dev)?;
        let sector = dev.sector_size();
        let primary = half(dev, PRIMARY);
        let backup = backup_half(dev);
        let unknown = |found: bool, lba: u64| !found && intact(dev, lba);
        let mut places = backup_places(dev).into_iter().flatten().filter(|&l| l > PRIMARY);
        if unknown(primary.is_some(), PRIMARY) || places.any(|l| unknown(backup.is_some(), l)) {
            return Err(REFUSED);
        }
        let table = match (primary, backup) {
            (Some(p), b) => {
                let sectors = table_sectors(p.count, sector);
                let damaged = match &b {
                    Some(b)
                        if b.lba != p.other
                            || (b.first_usable, b.last_usable, b.guid, b.count)
                                != (p.first_usable, p.last_usable, p.guid, p.count) =>
                    {
                        return Err(REFUSED);
                    }
                    Some(b) if b.entries != p.entries => Some("the backup table differs"),
                    Some(_) => None,
                    None => Some("the backup table is damaged"),
                };
                let other_table = b.as_ref().map_or_else(|| p.other.checked_sub(sectors), |b| Some(b.table_lba));
                let other_table = other_table.filter(|&t| t > p.last_usable).ok_or(REFUSED)?;
                Table { sector, other_lba: p.other, other_table, source: p, from_backup: false, damaged }
            }
            (None, Some(b)) => {
                let damaged = Some("the primary table is damaged");
                Table { sector, other_lba: PRIMARY, other_table: 2, source: b, from_backup: true, damaged }
            }
            (None, None) => return Err(REFUSED),
        };
        table.check_entries()?;
        Ok(table)
    }

    fn check_entries(&self) -> Result<()> {
        let mut used: Vec<(u64, u64)> = Vec::new();
        for i in 0..self.count() {
            let Some(e) = self.entry(i) else { continue };
            if e.first < self.source.first_usable || e.last > self.source.last_usable || e.first > e.last {
                return Err(REFUSED);
            }
            used.push((e.first, e.last));
        }
        used.sort_unstable();
        if used.windows(2).any(|w| w[1].0 <= w[0].1) {
            return Err("partitions overlap, nothing is changed");
        }
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.source.count
    }

    /// The used entry `i` (0-based).
    pub fn entry(&self, i: usize) -> Option<Entry> {
        let e = self.source.entries.get(i * ENTRY..(i + 1) * ENTRY)?;
        if e[..16] == [0; 16] {
            return None;
        }
        let mut name = [0u16; 36];
        for (to, c) in name.iter_mut().zip(e[56..128].chunks(2)) {
            *to = u16::from_le_bytes([c[0], c[1]]);
        }
        Some(Entry {
            kind: e[..16].try_into().ok()?,
            unique: e[16..32].try_into().ok()?,
            first: le64(e, 32),
            last: le64(e, 40),
            attributes: le64(e, 48),
            name,
        })
    }

    /// Changes entry `i` in memory; `commit` writes it. A change that would leave the usable area or touch another
    /// partition is refused.
    pub fn set(&mut self, i: usize, e: &Entry) -> Result<()> {
        if i >= self.count() || e.kind == [0; 16] {
            return Err(REFUSED);
        }
        let old = self.source.entries.clone();
        let to = &mut self.source.entries[i * ENTRY..(i + 1) * ENTRY];
        to[..16].copy_from_slice(&e.kind);
        to[16..32].copy_from_slice(&e.unique);
        to[32..40].copy_from_slice(&e.first.to_le_bytes());
        to[40..48].copy_from_slice(&e.last.to_le_bytes());
        to[48..56].copy_from_slice(&e.attributes.to_le_bytes());
        for (at, unit) in to[56..128].chunks_mut(2).zip(e.name) {
            at.copy_from_slice(&unit.to_le_bytes());
        }
        self.check_entries().inspect_err(|_| self.source.entries = old)
    }

    /// The largest run of sectors that no partition uses, aligned to `align`: (first, last).
    pub fn largest_gap(&self, align: u64) -> Option<(u64, u64)> {
        let mut used: Vec<(u64, u64)> =
            (0..self.count()).filter_map(|i| self.entry(i)).map(|e| (e.first, e.last)).collect();
        used.sort_unstable();
        used.push((self.source.last_usable.saturating_add(1), u64::MAX));
        let mut from = self.source.first_usable;
        let mut best: Option<(u64, u64)> = None;
        for (first, last) in used {
            let start = from.checked_next_multiple_of(align)?;
            if start < first && best.is_none_or(|(a, b)| first - start > b - a + 1) {
                best = Some((start, first - 1));
            }
            from = from.max(last.saturating_add(1));
        }
        best
    }

    /// The last sector partition `i` could grow to without touching anything.
    pub fn room_after(&self, i: usize) -> Option<u64> {
        let mine = self.entry(i)?;
        let next = (0..self.count()).filter_map(|n| self.entry(n)).map(|e| e.first).filter(|&f| f > mine.last).min();
        Some(next.map_or(self.source.last_usable, |f| f - 1))
    }

    fn header(&self, lba: u64, other: u64, table: u64, crc: u32) -> Vec<u8> {
        let mut h = alloc::vec![0u8; self.sector];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&(HEADER as u32).to_le_bytes());
        h[24..32].copy_from_slice(&lba.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&self.source.first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&self.source.last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&self.source.guid);
        h[72..80].copy_from_slice(&table.to_le_bytes());
        h[80..84].copy_from_slice(&(self.source.count as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY as u32).to_le_bytes());
        h[88..92].copy_from_slice(&crc.to_le_bytes());
        let own = crc32(&h[..HEADER]);
        h[16..20].copy_from_slice(&own.to_le_bytes());
        h
    }

    fn write_half(&self, dev: &dyn BlockDevice, lba: u64, other: u64, table: u64) -> Result<()> {
        let mut entries = self.source.entries.clone();
        let crc = crc32(&entries);
        entries.resize(table_sectors(self.source.count, self.sector) as usize * self.sector, 0);
        dev.write(table, &entries)?;
        dev.write(lba, &self.header(lba, other, table, crc))?;
        dev.flush()
    }

    /// Writes both copies, the damaged or unused one first, and reads them back.
    pub fn commit(&mut self, dev: &dyn BlockDevice) -> Result<()> {
        let source = (self.source.lba, self.source.table_lba);
        self.write_half(dev, self.other_lba, source.0, self.other_table)?;
        self.write_half(dev, source.0, self.other_lba, source.1)?;
        let (primary, backup) = (half(dev, PRIMARY), backup_half(dev));
        match (primary, backup) {
            (Some(p), Some(b)) if p.entries == self.source.entries && b.entries == self.source.entries => {
                if self.from_backup {
                    (self.source, self.other_lba, self.other_table) = (p, b.lba, b.table_lba);
                    self.from_backup = false;
                }
                self.damaged = None;
                Ok(())
            }
            _ => Err("the partition table did not read back as written"),
        }
    }
}

/// Partition type GUIDs as stored in an entry (the first three fields little-endian).
pub const DERPFS: [u8; 16] = stored(0x2B19E5D2_438F_4091_BCD7_4EAB682C685D);
pub const LINUX: [u8; 16] = stored(0x0FC63DAF_8483_4772_8E79_3D69D8477DE4);
pub const BASIC_DATA: [u8; 16] = stored(0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7);

const fn stored(guid: u128) -> [u8; 16] {
    let b = guid.to_be_bytes();
    [b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]
}
