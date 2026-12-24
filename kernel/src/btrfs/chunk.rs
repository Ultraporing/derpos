//! Allocating a chunk: a piece of the device for data or metadata, when the block groups there are used up. In one
//! transaction: the chunk item, the device extents and the device's count in the chunk tree, the block group, its
//! free space, and the superblock's copy of the device item. No system chunks are made: the chunk tree stays in the
//! ones the volume has.

use super::commit::{BLOCK_GROUP_ITEM, exclude_supers};
use super::txn::{insert, item};
use super::*;

const DEV_TREE: u64 = 4;
const FREE_SPACE_TREE: u64 = 10;
const DEV_ITEM: u8 = 216;
const DEV_EXTENT: u8 = 204;
const FREE_SPACE_INFO: u8 = 198;
const FREE_SPACE_EXTENT: u8 = 199;
/// The device item inside the superblock, and the objectid of chunks and of the device items.
const SUPER_DEV_ITEM: usize = 0xC9;
const FIRST_CHUNK: u64 = 256;
const DEV_ITEMS: u64 = 1;
/// Profile bits of a chunk type: RAID1, DUP and the ones DerpOS does not read; "single" has none.
const PROFILES: u64 = 0x7F8;
const DUP: u64 = 0x20;
const MIB: u64 = 1 << 20;

/// What a chunk holds.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Space {
    Data,
    System,
    Metadata,
}

impl Space {
    /// From the type of a chunk or block group; mixed ones are not written.
    pub(super) fn of(kind: u64) -> Result<Space> {
        match kind & 7 {
            1 => Ok(Space::Data),
            2 => Ok(Space::System),
            4 => Ok(Space::Metadata),
            _ => Err("btrfs: mixed block groups cannot be written yet"),
        }
    }

    /// The size Linux would take on a device of `total` bytes, and the smallest worth having.
    fn sizes(self, total: u64) -> (u64, u64) {
        let (most, least) = if self == Space::Data { (1024 * MIB, 64 * MIB) } else { (256 * MIB, 32 * MIB) };
        ((total / 10).clamp(least, most) / MIB * MIB, 8 * MIB)
    }
}

/// The first place of `length` bytes below `limit` that touches nothing in `used`, which is sorted by start.
fn gap(used: &[(u64, u64)], length: u64, limit: u64) -> Option<u64> {
    let mut at = MIB; // the first MiB of a device is never used
    for &(start, end) in used {
        if at.checked_add(length)? <= start {
            break;
        }
        at = at.max(end.checked_next_multiple_of(MIB)?);
    }
    (at.checked_add(length)? <= limit).then_some(at)
}

/// Places for every copy of the largest chunk up to `want` bytes that fits.
fn places(used: &[(u64, u64)], copies: usize, (mut want, least): (u64, u64), limit: u64) -> Option<(u64, Vec<u64>)> {
    while want >= least {
        let mut taken = used.to_vec();
        let mut found = Vec::new();
        for _ in 0..copies {
            let Some(at) = gap(&taken, want, limit) else { break };
            found.push(at);
            taken.push((at, at + want));
            taken.sort_unstable();
        }
        if found.len() == copies {
            return Some((want, found));
        }
        want = want / 2 / MIB * MIB;
    }
    None
}

impl Btrfs {
    /// Every piece of the device that is in use, by the device tree and by the chunks, and the UUID of the chunk
    /// tree as the device extents name it.
    fn device_extents(&mut self, device: u64) -> Result<(Vec<(u64, u64)>, Vec<u8>)> {
        let tree = self.root_of(DEV_TREE)?;
        let items = self.search(tree, Key::new(device, DEV_EXTENT, 0), Key::new(device, DEV_EXTENT, u64::MAX))?;
        let (mut used, mut uuid) = (Vec::new(), None);
        for (key, data) in items {
            let length = le64(&data, 24)?;
            used.push((key.offset, key.offset.checked_add(length).ok_or(BAD)?));
            uuid = Some(data.get(32..48).ok_or(BAD)?.to_vec());
        }
        for chunk in &self.chunks {
            for start in core::iter::once(chunk.physical).chain(chunk.mirror) {
                used.push((start, start.checked_add(chunk.length).ok_or(BAD)?));
            }
        }
        used.sort_unstable();
        Ok((used, uuid.ok_or("damaged btrfs: a device without extents")?))
    }

    /// The type a new chunk of this space gets: that of the chunks there are.
    fn chunk_type(&mut self, space: Space) -> Result<Option<u64>> {
        let (low, high) = (Key::new(FIRST_CHUNK, CHUNK_ITEM, 0), Key::new(FIRST_CHUNK, CHUNK_ITEM, u64::MAX));
        let mut kind = None;
        for (_, data) in self.search(self.chunk_tree, low, high)? {
            let found = le64(&data, 24)?;
            if Space::of(found) == Ok(space) {
                kind = Some(found);
            }
        }
        // Linux removes block groups that are empty; a single data chunk is its choice on one device
        Ok(kind.or((space == Space::Data).then_some(1)).filter(|k| k & PROFILES & !DUP == 0))
    }

    /// Allocates a chunk as part of the running transaction. `false`: there is none (no room on the device or for its
    /// records, a kind no chunk is made for, damaged records), and the transaction is as it was: the change goes on
    /// in the space there is.
    pub(super) fn grow(&mut self, space: Space) -> Result<bool> {
        let saved = (self.root_tree, self.chunk_tree, self.trees.clone(), self.txn.clone(), self.chunks.len());
        let grown = self.make_chunk(space);
        if !matches!(grown, Ok(true)) {
            let chunks;
            (self.root_tree, self.chunk_tree, self.trees, self.txn, chunks) = saved;
            self.chunks.truncate(chunks);
        }
        Ok(grown.unwrap_or(false))
    }

    fn make_chunk(&mut self, space: Space) -> Result<bool> {
        let dev = |at: usize| le64(&self.txn.superblock, SUPER_DEV_ITEM + at);
        let (device, total, device_used) = (dev(0)?, dev(8)?, dev(16)?);
        let uuid = self.txn.superblock.get(SUPER_DEV_ITEM + 66..SUPER_DEV_ITEM + 82).ok_or(BAD)?.to_vec();
        let Some(kind) = self.chunk_type(space)? else { return Ok(false) };
        let copies = if kind & DUP != 0 { 2 } else { 1 };
        // inside the device as the file system knows it, and inside the partition
        let limit = total.min(self.volume.sectors.saturating_mul(512));
        let (used, tree_uuid) = self.device_extents(device)?;
        let Some((length, physical)) = places(&used, copies, space.sizes(total), limit) else { return Ok(false) };
        let logical = self.chunks.iter().try_fold(0, |end: u64, c| c.start.checked_add(c.length).map(|e| end.max(e)));
        let logical = logical.and_then(|l| l.checked_next_multiple_of(MIB)).ok_or(BAD)?;
        let end = logical.checked_add(length).ok_or(BAD)?;
        let grown = length.checked_mul(copies as u64).and_then(|n| n.checked_add(device_used)).ok_or(BAD)?;

        let chunk = Chunk { start: logical, length, physical: physical[0], mirror: physical.get(1).copied() };
        self.chunks.push(chunk);
        self.txn.groups.push((logical, end, 0));
        // usable at once, behind what there is: its own records may not fit anywhere else. They are all made before
        // the commit records the blocks taken from it.
        let mut usable = alloc::vec![(logical, end)];
        exclude_supers(&chunk, &mut usable);
        match space {
            Space::Data => self.txn.data_free.append(&mut usable),
            Space::Metadata => self.txn.free.append(&mut usable),
            Space::System => self.txn.system_free.append(&mut usable),
        }
        self.add_chunk_items(logical, length, kind, (device, &uuid), &physical)?;
        for &at in &physical {
            let mut extent = Vec::with_capacity(48);
            for v in [CHUNK_TREE, FIRST_CHUNK, logical, length] {
                extent.extend_from_slice(&v.to_le_bytes());
            }
            extent.extend_from_slice(&tree_uuid);
            let key = Key::new(device, DEV_EXTENT, at);
            self.modify(DEV_TREE, key, |items| insert(items, key, extent))?;
        }
        let key = Key::new(DEV_ITEMS, DEV_ITEM, device);
        self.modify(CHUNK_TREE, key, |items| {
            let data = item(items, key)?;
            // the superblock's copy of the item must agree, or one of them is not to be trusted
            if le64(data, 16)? != device_used {
                return Err("damaged btrfs: the two records of the device differ");
            }
            data[16..24].copy_from_slice(&grown.to_le_bytes());
            Ok(())
        })?;
        self.txn.superblock[SUPER_DEV_ITEM + 16..SUPER_DEV_ITEM + 24].copy_from_slice(&grown.to_le_bytes());
        self.add_block_group(logical, length, kind)?;
        Ok(true)
    }

    fn add_chunk_items(
        &mut self,
        logical: u64,
        length: u64,
        kind: u64,
        (device, uuid): (u64, &[u8]),
        physical: &[u64],
    ) -> Result<()> {
        const STRIPE: u32 = 64 << 10;
        let sector = self.sector_size()? as u32;
        let mut data = Vec::new();
        for v in [length, 2 /* the extent tree */, STRIPE as u64, kind] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        for v in [STRIPE, STRIPE, sector] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        data.extend_from_slice(&(physical.len() as u16).to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes()); // sub stripes
        for &at in physical {
            data.extend_from_slice(&device.to_le_bytes());
            data.extend_from_slice(&at.to_le_bytes());
            data.extend_from_slice(uuid);
        }
        let key = Key::new(FIRST_CHUNK, CHUNK_ITEM, logical);
        self.modify(CHUNK_TREE, key, |items| insert(items, key, data))
    }

    /// The block group of a new chunk, and all of it as free.
    fn add_block_group(&mut self, start: u64, length: u64, kind: u64) -> Result<()> {
        let mut group = Vec::new();
        for v in [0, FIRST_CHUNK, kind] {
            group.extend_from_slice(&v.to_le_bytes());
        }
        let key = Key::new(start, BLOCK_GROUP_ITEM, length);
        let tree = self.block_group_tree()?;
        self.modify(tree, key, |items| insert(items, key, group))?;
        let key = Key::new(start, FREE_SPACE_INFO, length);
        let info = [1u32.to_le_bytes(), 0u32.to_le_bytes()].concat(); // one extent, no bitmaps
        self.modify(FREE_SPACE_TREE, key, |items| insert(items, key, info))?;
        let key = Key::new(start, FREE_SPACE_EXTENT, length);
        self.modify(FREE_SPACE_TREE, key, |items| insert(items, key, Vec::new()))
    }
}
