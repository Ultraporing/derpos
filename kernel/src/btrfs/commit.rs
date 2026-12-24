//! Making a transaction real: the records of used and free space follow the copied blocks until nothing changes any
//! more, then the new blocks are written (every copy), and only after a flush the superblocks that point at them.

use super::chunk::Space;
use super::refs::{EXTENT_TREE, METADATA_ITEM, Ref, TREE_FLAG};
use super::txn::{Event, insert, item};
use super::*;
use crate::crc32c::crc32c;

const BLOCK_GROUP_TREE: u64 = 11;
pub(super) const BLOCK_GROUP_ITEM: u8 = 192;
/// Below this much free metadata space a transaction first allocates another chunk.
const METADATA_LOW: u64 = 16 << 20;
const TREE_BLOCK_REF: u8 = 176;
const SUPER_MIRRORS: [u64; 3] = [SUPER_OFFSET, 64 << 20, 256 << 30];

/// The free space tree may list the places of the superblock copies as free: nothing else may be put there.
pub(super) fn exclude_supers(chunk: &Chunk, free: &mut Vec<(u64, u64)>) {
    for physical in core::iter::once(chunk.physical).chain(chunk.mirror) {
        for at in SUPER_MIRRORS {
            let low = at.max(physical);
            let high = (at + 0x10000).min(physical.saturating_add(chunk.length));
            if low >= high {
                continue;
            }
            let (from, to) = (chunk.start + (low - physical), chunk.start + (high - physical));
            let mut left = Vec::with_capacity(free.len() + 1);
            for &(start, end) in free.iter() {
                left.extend([(start, end.min(from)), (start.max(to), end)].into_iter().filter(|r| r.0 < r.1));
            }
            *free = left;
        }
    }
}

impl Btrfs {
    pub(super) fn block_group_tree(&self) -> Result<u64> {
        Ok(if le64(&self.txn.superblock, 0xB4)? & 8 != 0 { BLOCK_GROUP_TREE } else { EXTENT_TREE })
    }

    /// Starts a transaction: the block groups and the free metadata space.
    pub(super) fn begin(&mut self) -> Result<()> {
        self.last = None; // every change of the volume goes through here
        self.txn.dirty.clear();
        self.txn.events.clear();
        self.txn.free.clear();
        self.txn.data_free.clear();
        self.txn.system_free.clear();
        self.txn.reserve = 0;
        self.txn.groups.clear();
        self.txn.sizes.clear();
        self.txn.grown = 0;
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
            let kind = le64(data, 16)?;
            if kind & 7 != 0 {
                let mut usable = Vec::new();
                for (start, length) in self.free_space(chunk.start, end)?.extents {
                    usable.push((start, start.checked_add(length).ok_or(BAD)?));
                }
                exclude_supers(&chunk, &mut usable);
                let list = match Space::of(kind)? {
                    Space::Data => &mut self.txn.data_free,
                    Space::System => &mut self.txn.system_free,
                    Space::Metadata => &mut self.txn.free,
                };
                list.append(&mut usable);
            }
        }
        let metadata: u64 = self.txn.free.iter().map(|r| r.1.saturating_sub(r.0)).sum();
        if metadata < METADATA_LOW {
            // without room for one the change goes on in what is there
            self.grow(Space::Metadata)?;
        }
        Ok(())
    }

    /// Room that later changes (also those of Linux) need must stay: not for removing, which frees it.
    pub(super) fn keep_reserve(&mut self) {
        self.txn.reserve = (64 * self.node_size as u64).max(1 << 20);
    }

    /// Records one block in the extent tree and the free space tree.
    fn record(&mut self, event: Event) -> Result<()> {
        let size = self.node_size as u64;
        let key = Key::new(event.bytenr, METADATA_ITEM, event.level as u64);
        let generation = self.txn.generation;
        let free = if event.taken {
            self.modify(EXTENT_TREE, key, |items| {
                let mut data = alloc::vec![0u8; 33];
                data[0..8].copy_from_slice(&1u64.to_le_bytes()); // references
                data[8..16].copy_from_slice(&generation.to_le_bytes());
                data[16..24].copy_from_slice(&TREE_FLAG.to_le_bytes());
                data[24] = TREE_BLOCK_REF;
                data[25..33].copy_from_slice(&event.owner.to_le_bytes());
                insert(items, key, data)
            })?;
            false
        } else {
            // a snapshot may go on using the block
            self.change_ref(key, Ref::Tree(event.owner), false)? == 0
        };
        let change = if event.taken { size as i64 } else { -(size as i64) };
        // what the tree reaches, shared or not
        *self.txn.sizes.entry(event.owner).or_default() += change;
        if !event.taken && !free {
            return Ok(());
        }
        let group = self
            .txn
            .groups
            .iter_mut()
            .find(|g| event.bytenr >= g.0 && event.bytenr < g.1)
            .ok_or("btrfs: a block outside every block group")?;
        group.2 += change;
        let (start, end) = (group.0, group.1);
        self.txn.grown += change;
        self.record_free(start, end, event.bytenr, size, event.taken)
    }

    /// Brings block group use and root items up to date. `true` if something had to be changed.
    fn settle(&mut self) -> Result<bool> {
        let mut changed = false;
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
                changed = true;
            }
        }
        // the blocks just copied are recorded first
        if changed {
            return Ok(true);
        }
        for tree in self.trees.clone() {
            if !self.txn.dirty.contains_key(&tree.bytenr) {
                continue;
            }
            let found =
                self.search(self.root_tree, Key::new(tree.id, ROOT_ITEM, 0), Key::new(tree.id, ROOT_ITEM, u64::MAX))?;
            let (key, data) = found.last().ok_or(BAD)?;
            let (key, level) = (*key, self.txn.dirty[&tree.bytenr][100]);
            let grown = self.txn.sizes.get(&tree.id).copied().unwrap_or(0);
            if grown == 0 && le64(data, 176)? == tree.bytenr && le64(data, 160)? == self.txn.generation {
                continue;
            }
            let generation = self.txn.generation;
            self.modify(1, key, |items| {
                let data = item(items, key)?;
                if data.len() < 247 {
                    return Err("btrfs: old kind of root item");
                }
                let used = le64(data, 192)?.checked_add_signed(grown).ok_or(BAD)?;
                data[192..200].copy_from_slice(&used.to_le_bytes());
                data[160..168].copy_from_slice(&generation.to_le_bytes());
                data[176..184].copy_from_slice(&tree.bytenr.to_le_bytes());
                data[238] = level;
                data[239..247].copy_from_slice(&generation.to_le_bytes());
                Ok(())
            })?;
            self.txn.sizes.remove(&tree.id);
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn commit(&mut self) -> Result<()> {
        // nothing changed: a new superblock would name a generation that no tree root has
        if self.txn.dirty.is_empty() && self.txn.events.is_empty() {
            return Ok(());
        }
        for _ in 0..1000 {
            while let Some(event) = self.txn.events.pop_front() {
                self.record(event)?;
            }
            if !self.settle()? && self.txn.events.is_empty() {
                let left: u64 = self.txn.free.iter().map(|r| r.1.saturating_sub(r.0)).sum();
                if left < self.txn.reserve {
                    return Err("btrfs: the metadata space is nearly full and there is no room for another chunk");
                }
                // after a failed write the disk may hold either state: nothing more is written
                return self.write_out().inspect_err(|_| self.writable = false);
            }
        }
        Err("btrfs: the transaction does not settle")
    }

    fn write_out(&mut self) -> Result<()> {
        let mut dirty = core::mem::take(&mut self.txn.dirty);
        for (&logical, block) in &mut dirty {
            let sum = crc32c(&block[32..]);
            block[0..4].copy_from_slice(&sum.to_le_bytes());
            self.write_logical(logical, block)?;
        }
        self.txn.dirty = dirty;
        self.volume.flush()?;

        let root_level = self.txn.dirty.get(&self.root_tree.bytenr).map_or(self.txn.superblock[0xC6], |b| b[100]);
        let chunk_level = self.txn.dirty.get(&self.chunk_tree.bytenr).map(|b| b[100]);
        // copies only inside the file system, which may be smaller than its partition
        let size = le64(&self.txn.superblock, 0xD1)?.min(self.volume.sectors * 512);
        let superblock = &mut self.txn.superblock;
        superblock[0x48..0x50].copy_from_slice(&self.txn.generation.to_le_bytes());
        superblock[0x50..0x58].copy_from_slice(&self.root_tree.bytenr.to_le_bytes());
        superblock[0xC6] = root_level;
        if let Some(level) = chunk_level {
            superblock[0x58..0x60].copy_from_slice(&self.chunk_tree.bytenr.to_le_bytes());
            superblock[0xA4..0xAC].copy_from_slice(&self.txn.generation.to_le_bytes());
            superblock[0xC7] = level;
        }
        let used = le64(superblock, 0x78)?.checked_add_signed(self.txn.grown).ok_or(BAD)?;
        superblock[0x78..0x80].copy_from_slice(&used.to_le_bytes());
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
