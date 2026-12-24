//! File data on the volume: finding room, the records of extents and their references, and their checksums.

use super::chunk::Space;
use super::refs::{DATA_FLAG, DATA_REF, EXTENT_ITEM, EXTENT_TREE, Ref};
use super::txn::{insert, remove};
use super::*;
use crate::crc32c::crc32c;

const CSUM_TREE: u64 = 7;
const CSUM_OBJECT: u64 = -10i64 as u64;
const EXTENT_CSUM: u8 = 128;

impl Btrfs {
    /// Writes to a logical address, every copy. Only for blocks that are free in the committed state.
    pub(super) fn write_logical(&self, logical: u64, data: &[u8]) -> Result<()> {
        let chunk = self
            .chunks
            .iter()
            .find(|c| logical >= c.start && logical - c.start + data.len() as u64 <= c.length)
            .ok_or("damaged btrfs: unmapped block")?;
        for start in core::iter::once(chunk.physical).chain(chunk.mirror) {
            let at = start.checked_add(logical - chunk.start).ok_or(BAD)?;
            self.volume.write(at / 512, data)?;
        }
        Ok(())
    }

    /// Up to `want` bytes (whole sectors) of free data space: (address, length). Space freed by this transaction is
    /// not handed out again before it is committed.
    pub(super) fn allocate(&mut self, want: u64) -> Result<(u64, u64)> {
        let sector = self.sector_size()?;
        let aligned = |&(start, end): &(u64, u64)| {
            let start = start.next_multiple_of(sector);
            (start, end.saturating_sub(start) / sector * sector)
        };
        let pick = |ranges: &[(u64, u64)]| {
            ranges.iter().position(|r| aligned(r).1 >= want).or_else(|| {
                (0..ranges.len()).filter(|&i| aligned(&ranges[i]).1 >= sector).max_by_key(|&i| aligned(&ranges[i]).1)
            })
        };
        let mut slot = pick(&self.txn.data_free);
        if slot.is_none() && self.grow(Space::Data)? {
            slot = pick(&self.txn.data_free);
        }
        let slot = slot.ok_or("btrfs: no free data space and no room on the disk for another chunk")?;
        let (start, length) = aligned(&self.txn.data_free[slot]);
        let length = length.min(want);
        self.txn.data_free[slot].0 = start + length;
        Ok((start, length))
    }

    /// Counts data space as taken or given back: block group, superblock and free space tree.
    fn account(&mut self, bytenr: u64, length: u64, taken: bool) -> Result<()> {
        let group = self
            .txn
            .groups
            .iter_mut()
            .find(|g| bytenr >= g.0 && bytenr.checked_add(length).is_some_and(|end| end <= g.1))
            .ok_or("btrfs: data outside every block group")?;
        let change = if taken { length as i64 } else { -(length as i64) };
        group.2 += change;
        let (start, end) = (group.0, group.1);
        self.txn.grown += change;
        self.record_free(start, end, bytenr, length, taken)
    }

    /// The extent record of new data, with the one reference of the file that holds it.
    pub(super) fn new_data_extent(&mut self, bytenr: u64, length: u64, node: Node, offset: u64) -> Result<()> {
        let mut data = alloc::vec![0u8; 53];
        data[0..8].copy_from_slice(&1u64.to_le_bytes()); // references
        data[8..16].copy_from_slice(&self.txn.generation.to_le_bytes());
        data[16..24].copy_from_slice(&DATA_FLAG.to_le_bytes());
        data[24] = DATA_REF;
        data[25..33].copy_from_slice(&node.tree.to_le_bytes());
        data[33..41].copy_from_slice(&node.ino.to_le_bytes());
        data[41..49].copy_from_slice(&offset.to_le_bytes());
        data[49..53].copy_from_slice(&1u32.to_le_bytes());
        let key = Key::new(bytenr, EXTENT_ITEM, length);
        self.modify(EXTENT_TREE, key, |items| insert(items, key, data))?;
        self.account(bytenr, length, true)
    }

    /// One reference of a file to a data extent goes; the last one frees the extent and its checksums.
    pub(super) fn drop_data_ref(&mut self, bytenr: u64, length: u64, node: Node, offset: u64) -> Result<()> {
        let what = Ref::Data { root: node.tree, ino: node.ino, offset };
        if self.change_ref(Key::new(bytenr, EXTENT_ITEM, length), what, false)? != 0 {
            return Ok(());
        }
        self.drop_sums(bytenr, length)?;
        self.account(bytenr, length, false)
    }

    /// A second file extent item of the same file comes to refer to a data extent (at the same `offset`).
    pub(super) fn add_data_ref(&mut self, bytenr: u64, length: u64, node: Node, offset: u64) -> Result<()> {
        let what = Ref::Data { root: node.tree, ino: node.ino, offset };
        self.change_ref(Key::new(bytenr, EXTENT_ITEM, length), what, true).map(|_| ())
    }

    /// The checksum items that reach into `bytenr..bytenr + length`.
    fn sums(&mut self, bytenr: u64, length: u64) -> Result<Vec<(Key, Vec<u8>)>> {
        let sector = self.sector_size()?;
        let tree = self.root_of(CSUM_TREE)?;
        // no item can hold more than a block's worth of checksums
        let reach = (self.node_size as u64 / 4) * sector;
        let end = bytenr.checked_add(length).ok_or(BAD)?;
        let low = Key::new(CSUM_OBJECT, EXTENT_CSUM, bytenr.saturating_sub(reach));
        let mut found = self.search(tree, low, Key::new(CSUM_OBJECT, EXTENT_CSUM, end - 1))?;
        found.retain(|(key, data)| key.offset.saturating_add(data.len() as u64 / 4 * sector) > bytenr);
        Ok(found)
    }

    pub(super) fn add_sums(&mut self, bytenr: u64, data: &[u8]) -> Result<()> {
        let sector = self.sector_size()? as usize;
        let sums: Vec<u8> = data.chunks(sector).flat_map(|s| crc32c(s).to_le_bytes()).collect();
        // one item must fit into a block of any size
        let most = self.node_size / 4;
        for (i, piece) in sums.chunks(most).enumerate() {
            let key = Key::new(CSUM_OBJECT, EXTENT_CSUM, bytenr + (i * (most / 4) * sector) as u64);
            self.modify(CSUM_TREE, key, |items| insert(items, key, piece.to_vec()))?;
        }
        Ok(())
    }

    /// Removes the checksums of freed data; an item that covers more keeps the rest.
    fn drop_sums(&mut self, bytenr: u64, length: u64) -> Result<()> {
        let sector = self.sector_size()?;
        let end = bytenr.checked_add(length).ok_or(BAD)?;
        for (key, data) in self.sums(bytenr, length)? {
            self.modify(CSUM_TREE, key, |items| remove(items, key).map(|_| ()))?;
            let covered = data.len() as u64 / 4 * sector;
            if key.offset < bytenr {
                let head = data[..((bytenr - key.offset) / sector * 4) as usize].to_vec();
                self.modify(CSUM_TREE, key, |items| insert(items, key, head))?;
            }
            if key.offset.saturating_add(covered) > end {
                let tail = data[((end - key.offset) / sector * 4) as usize..].to_vec();
                let key = Key::new(CSUM_OBJECT, EXTENT_CSUM, end);
                self.modify(CSUM_TREE, key, |items| insert(items, key, tail))?;
            }
        }
        Ok(())
    }

    /// Checks the data a file extent item refers to against its checksums.
    pub(super) fn verify_extent(&mut self, extent: &[u8]) -> Result<()> {
        const DAMAGED: &str = "btrfs: a data checksum does not match, the file is damaged";
        let (compression, kind) = (extent[16], extent[20]);
        let (disk, disk_length) = (le64(extent, 21)?, le64(extent, 29)?);
        if kind != 1 || disk == 0 {
            return Ok(()); // preallocated and holes hold no data
        }
        let (from, length) = if compression == 0 {
            (disk.checked_add(le64(extent, 37)?).ok_or(BAD)?, le64(extent, 45)?)
        } else {
            (disk, disk_length)
        };
        let sector = self.sector_size()?;
        let end = from.checked_add(length).ok_or(BAD)?;
        let mut checked = 0;
        let mut block = alloc::vec![0u8; sector as usize];
        for (key, sums) in self.sums(from, length)? {
            for (i, sum) in sums.chunks_exact(4).enumerate() {
                let at = key.offset.saturating_add(i as u64 * sector);
                if at >= from && at < end {
                    self.read_logical(at, &mut block)?;
                    if crc32c(&block).to_le_bytes() != sum {
                        return Err(DAMAGED);
                    }
                    checked += sector;
                }
            }
        }
        if checked == length { Ok(()) } else { Err(DAMAGED) }
    }
}
