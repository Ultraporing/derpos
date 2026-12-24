//! The free space tree. A block group keeps its free space either as one item per extent or, when it is cut into many
//! pieces, as bitmaps with one bit per sector.

use super::txn::{insert, item, remove};
use super::*;

const FREE_SPACE_TREE: u64 = 10;
const FREE_SPACE_INFO: u8 = 198;
const FREE_SPACE_EXTENT: u8 = 199;
const FREE_SPACE_BITMAP: u8 = 200;

pub(super) struct Free {
    /// (start, length), neighbours joined.
    pub extents: Vec<(u64, u64)>,
    /// The bitmap items (start, length covered); empty if the group uses extent items.
    bitmaps: Vec<(u64, u64)>,
}

impl Btrfs {
    pub(super) fn sector_size(&self) -> Result<u64> {
        let size = le32(&self.txn.superblock, 0x90)? as u64;
        if size.is_power_of_two() && (512..=65536).contains(&size) { Ok(size) } else { Err(BAD) }
    }

    /// The free space of a block group, as the tree has it now.
    pub(super) fn free_space(&mut self, start: u64, end: u64) -> Result<Free> {
        let sector = self.sector_size()?;
        let tree = self.root_of(FREE_SPACE_TREE)?;
        let items = self.search(tree, Key::new(start, 0, 0), Key::new(end - 1, u8::MAX, u64::MAX))?;
        let mut free = Free { extents: Vec::new(), bitmaps: Vec::new() };
        let mut add = |at: u64, length: u64| match free.extents.last_mut() {
            Some(last) if last.0 + last.1 == at => last.1 += length,
            _ => free.extents.push((at, length)),
        };
        for (key, data) in items {
            if key.kind == FREE_SPACE_INFO {
                continue;
            }
            if key.object.checked_add(key.offset).is_none_or(|e| e > end) {
                return Err(BAD);
            }
            match key.kind {
                FREE_SPACE_EXTENT => add(key.object, key.offset),
                FREE_SPACE_BITMAP => {
                    let sectors = key.offset / sector;
                    if sectors > data.len() as u64 * 8 {
                        return Err(BAD);
                    }
                    for i in 0..sectors {
                        if data[(i / 8) as usize] & 1 << (i % 8) != 0 {
                            add(key.object + i * sector, sector);
                        }
                    }
                    free.bitmaps.push((key.object, key.offset));
                }
                _ => return Err(BAD),
            }
        }
        Ok(free)
    }

    /// Takes `size` bytes at `at` out of the free space of a group, or gives them back.
    pub(super) fn record_free(&mut self, group: u64, end: u64, at: u64, size: u64, taken: bool) -> Result<()> {
        let free = self.free_space(group, end)?;
        // which free extents go away and which appear
        let (mut gone, mut new) = (Vec::new(), Vec::new());
        if taken {
            let &(start, length) = free
                .extents
                .iter()
                .find(|&&(s, l)| s <= at && at + size <= s + l)
                .ok_or("btrfs: the free space tree disagrees")?;
            gone.push((start, length));
            new.extend([(start, at - start), (at + size, start + length - at - size)].into_iter().filter(|p| p.1 != 0));
        } else {
            let mut merged = (at, size);
            for &(start, length) in &free.extents {
                if start < at + size && at < start + length {
                    return Err("btrfs: the free space tree disagrees");
                }
                if start + length == at {
                    merged = (start, length + merged.1);
                    gone.push((start, length));
                } else if start == at + size {
                    merged.1 += length;
                    gone.push((start, length));
                }
            }
            new.push(merged);
        }
        let change = new.len() as i64 - gone.len() as i64;
        if free.bitmaps.is_empty() {
            for (start, length) in gone {
                let key = Key::new(start, FREE_SPACE_EXTENT, length);
                self.modify(FREE_SPACE_TREE, key, |items| remove(items, key).map(|_| ()))?;
            }
            for (start, length) in new {
                let key = Key::new(start, FREE_SPACE_EXTENT, length);
                self.modify(FREE_SPACE_TREE, key, |items| insert(items, key, Vec::new()))?;
            }
        } else {
            self.set_bits(&free.bitmaps, at, size, !taken)?;
        }
        let key = Key::new(group, FREE_SPACE_INFO, end - group);
        self.modify(FREE_SPACE_TREE, key, |items| {
            let data = item(items, key)?;
            let count = (le32(data, 0)? as i64 + change) as u32;
            data.get_mut(0..4).ok_or(BAD)?.copy_from_slice(&count.to_le_bytes());
            Ok(())
        })
    }

    fn set_bits(&mut self, bitmaps: &[(u64, u64)], at: u64, size: u64, free: bool) -> Result<()> {
        let sector = self.sector_size()?;
        let mut done = 0;
        for &(start, length) in bitmaps {
            let (from, to) = (at.max(start), (at + size).min(start + length));
            if from >= to {
                continue;
            }
            let key = Key::new(start, FREE_SPACE_BITMAP, length);
            self.modify(FREE_SPACE_TREE, key, |items| {
                let data = item(items, key)?;
                for i in (from - start) / sector..(to - start) / sector {
                    let byte = data.get_mut((i / 8) as usize).ok_or(BAD)?;
                    *byte = *byte & !(1 << (i % 8)) | (free as u8) << (i % 8);
                }
                Ok(())
            })?;
            done += to - from;
        }
        if done == size { Ok(()) } else { Err("btrfs: a bitmap is missing") }
    }
}
