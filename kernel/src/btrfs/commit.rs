//! Making a transaction real: the records of used and free space follow the copied blocks until nothing changes any
//! more, then the new blocks are written (every copy), and only after a flush the superblocks that point at them.

use super::txn::{Event, insert, item, remove};
use super::*;
use crate::crc32c::crc32c;

const EXTENT_TREE: u64 = 2;
const FREE_SPACE_TREE: u64 = 10;
const BLOCK_GROUP_TREE: u64 = 11;
const BLOCK_GROUP_ITEM: u8 = 192;
const METADATA_ITEM: u8 = 169;
const TREE_BLOCK_REF: u8 = 176;
const FREE_SPACE_INFO: u8 = 198;
const FREE_SPACE_EXTENT: u8 = 199;
const SUPER_MIRRORS: [u64; 3] = [SUPER_OFFSET, 64 << 20, 256 << 30];

impl Btrfs {
    fn block_group_tree(&self) -> Result<u64> {
        Ok(if le64(&self.txn.superblock, 0xB4)? & 8 != 0 { BLOCK_GROUP_TREE } else { EXTENT_TREE })
    }

    /// Starts a transaction: the block groups and the free metadata space.
    pub(super) fn begin(&mut self) -> Result<()> {
        self.txn.dirty.clear();
        self.txn.events.clear();
        self.txn.free.clear();
        self.txn.groups.clear();
        self.txn.generation = le64(&self.txn.superblock, 0x48)?.checked_add(1).ok_or(BAD)?;
        let tree = self.block_group_tree()?;
        let tree = self.root_of(tree)?;
        // one block group per chunk, looked up one by one: the extent tree of a big disk is huge
        for chunk in self.chunks.clone() {
            let end = chunk.start.checked_add(chunk.length).ok_or(BAD)?;
            let key = Key::new(chunk.start, BLOCK_GROUP_ITEM, chunk.length);
            let found = self.search(tree, key, key)?;
            let (_, data) = found.first().ok_or("damaged btrfs: a chunk without block group")?;
            self.txn.groups.push((chunk.start, end, 0));
            if le64(data, 16)? & 4 != 0 {
                // metadata: new blocks come from here
                for (start, length) in self.free_extents(chunk.start, end)? {
                    self.txn.free.push((start, start + length));
                }
            }
        }
        Ok(())
    }

    /// The free extents of a block group, as the free space tree has them now.
    fn free_extents(&mut self, start: u64, end: u64) -> Result<Vec<(u64, u64)>> {
        let tree = self.root_of(FREE_SPACE_TREE)?;
        let items = self.search(tree, Key::new(start, 0, 0), Key::new(end - 1, u8::MAX, u64::MAX))?;
        let mut out = Vec::new();
        for (key, data) in items {
            match key.kind {
                FREE_SPACE_INFO if le32(&data, 4)? & 1 != 0 => {
                    return Err("btrfs: free space kept as bitmaps is not supported yet");
                }
                FREE_SPACE_EXTENT if key.object.checked_add(key.offset).is_some_and(|e| e <= end) => {
                    out.push((key.object, key.offset));
                }
                FREE_SPACE_INFO => {}
                _ => return Err(BAD),
            }
        }
        Ok(out)
    }

    /// Records one block in the extent tree and the free space tree.
    fn record(&mut self, event: Event) -> Result<()> {
        let size = self.node_size as u64;
        let key = Key::new(event.bytenr, METADATA_ITEM, event.level as u64);
        let generation = self.txn.generation;
        self.modify(EXTENT_TREE, key, |items| {
            if event.taken {
                let mut data = alloc::vec![0u8; 33];
                data[0..8].copy_from_slice(&1u64.to_le_bytes()); // references
                data[8..16].copy_from_slice(&generation.to_le_bytes());
                data[16..24].copy_from_slice(&2u64.to_le_bytes()); // a tree block
                data[24] = TREE_BLOCK_REF;
                data[25..33].copy_from_slice(&event.owner.to_le_bytes());
                return insert(items, key, data);
            }
            let old = remove(items, key)?;
            let ours = old.len() == 33 && old[24] == TREE_BLOCK_REF && le64(&old, 25)? == event.owner;
            if !ours || le64(&old, 0)? != 1 || le64(&old, 16)? != 2 {
                return Err("btrfs: a block is shared with a snapshot (writing there is not supported yet)");
            }
            Ok(())
        })?;
        let group = self
            .txn
            .groups
            .iter_mut()
            .find(|g| event.bytenr >= g.0 && event.bytenr < g.1)
            .ok_or("btrfs: a block outside every block group")?;
        group.2 += if event.taken { size as i64 } else { -(size as i64) };
        let (start, end) = (group.0, group.1);
        self.record_free(start, end, event.bytenr, size, event.taken)
    }

    fn record_free(&mut self, group: u64, end: u64, at: u64, size: u64, taken: bool) -> Result<()> {
        let free = self.free_extents(group, end)?;
        let (mut gone, mut new) = (Vec::new(), Vec::new());
        if taken {
            let &(start, length) = free
                .iter()
                .find(|&&(s, l)| s <= at && at + size <= s + l)
                .ok_or("btrfs: the free space tree disagrees")?;
            gone.push((start, length));
            new.extend([(start, at - start), (at + size, start + length - at - size)].into_iter().filter(|p| p.1 != 0));
        } else {
            let mut merged = (at, size);
            for &(start, length) in &free {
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
        for (start, length) in gone {
            let key = Key::new(start, FREE_SPACE_EXTENT, length);
            self.modify(FREE_SPACE_TREE, key, |items| remove(items, key).map(|_| ()))?;
        }
        for (start, length) in new {
            let key = Key::new(start, FREE_SPACE_EXTENT, length);
            self.modify(FREE_SPACE_TREE, key, |items| insert(items, key, Vec::new()))?;
        }
        let key = Key::new(group, FREE_SPACE_INFO, end - group);
        self.modify(FREE_SPACE_TREE, key, |items| {
            let data = item(items, key)?;
            let count = (le32(data, 0)? as i64 + change) as u32;
            data[0..4].copy_from_slice(&count.to_le_bytes());
            Ok(())
        })
    }

    /// Brings block group use and root items up to date. `true` if something had to be changed.
    fn settle(&mut self) -> Result<bool> {
        for i in 0..self.txn.groups.len() {
            let (start, end, change) = self.txn.groups[i];
            if change != 0 {
                self.txn.groups[i].2 = 0;
                let key = Key::new(start, BLOCK_GROUP_ITEM, end - start);
                let tree = self.block_group_tree()?;
                self.modify(tree, key, |items| {
                    let data = item(items, key)?;
                    let used = le64(data, 0)?.checked_add_signed(change).ok_or(BAD)?;
                    data[0..8].copy_from_slice(&used.to_le_bytes());
                    Ok(())
                })?;
                return Ok(true);
            }
        }
        for tree in self.trees.clone() {
            if !self.txn.dirty.contains_key(&tree.bytenr) {
                continue;
            }
            let found =
                self.search(self.root_tree, Key::new(tree.id, ROOT_ITEM, 0), Key::new(tree.id, ROOT_ITEM, u64::MAX))?;
            let (key, data) = found.last().ok_or(BAD)?;
            let (key, level) = (*key, self.txn.dirty[&tree.bytenr][100]);
            if le64(data, 176)? == tree.bytenr && le64(data, 160)? == self.txn.generation {
                continue;
            }
            let generation = self.txn.generation;
            self.modify(1, key, |items| {
                let data = item(items, key)?;
                if data.len() < 247 {
                    return Err("btrfs: old kind of root item");
                }
                data[160..168].copy_from_slice(&generation.to_le_bytes());
                data[176..184].copy_from_slice(&tree.bytenr.to_le_bytes());
                data[238] = level;
                data[239..247].copy_from_slice(&generation.to_le_bytes());
                Ok(())
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn commit(&mut self) -> Result<()> {
        for _ in 0..1000 {
            while let Some(event) = self.txn.events.pop_front() {
                self.record(event)?;
            }
            if !self.settle()? && self.txn.events.is_empty() {
                // after a failed write the disk may hold either state: nothing more is written
                return self.write_out().inspect_err(|_| self.writable = false);
            }
        }
        Err("btrfs: the transaction does not settle")
    }

    fn write_out(&mut self) -> Result<()> {
        for (&logical, block) in &mut self.txn.dirty {
            let sum = crc32c(&block[32..]);
            block[0..4].copy_from_slice(&sum.to_le_bytes());
            let chunk = self
                .chunks
                .iter()
                .find(|c| logical >= c.start && logical - c.start + block.len() as u64 <= c.length)
                .ok_or("damaged btrfs: unmapped block")?;
            for start in core::iter::once(chunk.physical).chain(chunk.mirror) {
                self.volume.write((start + logical - chunk.start) / 512, block)?;
            }
        }
        self.volume.flush()?;
        let root_level = self.txn.dirty.get(&self.root_tree.bytenr).map_or(self.txn.superblock[0xC6], |b| b[100]);
        // copies only inside the file system, which may be smaller than its partition
        let size = le64(&self.txn.superblock, 0xD1)?.min(self.volume.sectors * 512);
        let superblock = &mut self.txn.superblock;
        superblock[0x48..0x50].copy_from_slice(&self.txn.generation.to_le_bytes());
        superblock[0x50..0x58].copy_from_slice(&self.root_tree.bytenr.to_le_bytes());
        superblock[0xC6] = root_level;
        for at in SUPER_MIRRORS {
            if at + 4096 > size {
                break;
            }
            superblock[0x30..0x38].copy_from_slice(&at.to_le_bytes());
            let sum = crc32c(&superblock[32..]);
            superblock[0..4].copy_from_slice(&sum.to_le_bytes());
            self.volume.write(at / 512, superblock)?;
        }
        self.volume.flush()?;
        self.txn.dirty.clear();
        Ok(())
    }
}
