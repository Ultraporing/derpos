//! Block bitmaps: allocating and releasing blocks.

use super::*;

impl Writer {
    pub(super) fn is_reserved(&self, block: u64) -> bool {
        let i = self.reserved_areas.partition_point(|a| a.0 <= block);
        i > 0 && block < self.reserved_areas[i - 1].1
    }

    pub(super) fn group_start(&self, group: u32) -> u64 {
        self.ext.first_data_block + group as u64 * self.ext.blocks_per_group as u64
    }

    pub(super) fn blocks_in_group(&self, group: u32) -> usize {
        (self.ext.blocks - self.group_start(group)).min(self.ext.blocks_per_group as u64) as usize
    }

    /// The block bitmap of a group, verified; for a group that was never
    /// initialized it is computed from the layout.
    pub(super) fn block_bitmap(&self, tx: &Tx, group: u32, d: &[u8]) -> Result<Vec<u8>> {
        let [at, _, _] = self.locations(d);
        let count = self.blocks_in_group(group);
        let map = if self.flags_of(d) & BLOCK_UNINIT != 0 {
            let mut map = alloc::vec![0u8; self.bs()];
            let start = self.group_start(group);
            let end = start + count as u64;
            let first = self.reserved_areas.partition_point(|a| a.1 <= start);
            for &(from, to) in &self.reserved_areas[first..] {
                if from >= end {
                    break;
                }
                for b in from.max(start)..to.min(end) {
                    set_bit(&mut map, (b - start) as usize, true);
                }
            }
            for i in count..self.bs() * 8 {
                set_bit(&mut map, i, true);
            }
            map
        } else {
            let map = self.peek(tx, at)?;
            if !self.bitmap_checksum_ok(d, &map, self.ext.blocks_per_group, 0x18, 0x38) {
                return Err(CHECKSUM);
            }
            map
        };
        // The count in the descriptor must agree, also for computed bitmaps.
        if (0..count).filter(|&i| !bit(&map, i)).count() != self.free_blocks_of(d) as usize {
            return Err("damaged ext4: block bitmap and free count disagree");
        }
        Ok(map)
    }

    pub(super) fn store_block_bitmap(
        &self,
        tx: &mut Tx,
        group: u32,
        mut d: Vec<u8>,
        map: Vec<u8>,
        free: u32,
    ) -> Result<()> {
        let [at, _, _] = self.locations(&d);
        set_split16(&mut d, 0x0C, self.wide().then_some(0x2C), free);
        if self.group_csum() {
            let flags = self.flags_of(&d) & !BLOCK_UNINIT;
            wr16(&mut d, 0x12, flags);
        }
        self.set_bitmap_checksum(&mut d, &map, self.ext.blocks_per_group, 0x18, 0x38);
        tx.blocks.insert(at, map);
        self.set_descriptor(tx, group, d)
    }

    /// Allocates `count` blocks, as (start, length) runs.
    pub(super) fn allocate(&self, tx: &mut Tx, count: u64, goal: u32) -> Result<Vec<(u64, u64)>> {
        let reserved = rd32(&self.superblock, 0x08) as u64
            | if self.ext.incompat & crate::ext4::IS_64BIT != 0 {
                (rd32(&self.superblock, 0x154) as u64) << 32
            } else {
                0
            };
        if count > tx.free_blocks.saturating_sub(reserved) {
            return Err(FULL);
        }
        let mut runs: Vec<(u64, u64)> = Vec::new();
        let mut left = count;
        for i in 0..self.groups {
            if left == 0 {
                break;
            }
            let group = ((goal as u64 + i as u64) % self.groups as u64) as u32;
            let d = self.descriptor(tx, group)?;
            let mut free = self.free_blocks_of(&d);
            if free == 0 {
                continue;
            }
            let mut map = self.block_bitmap(tx, group, &d)?;
            let start = self.group_start(group);
            for index in 0..self.blocks_in_group(group) {
                if left == 0 {
                    break;
                }
                if bit(&map, index) {
                    continue;
                }
                let block = start + index as u64;
                if self.is_reserved(block) || tx.blocks.contains_key(&block) {
                    return Err("damaged ext4: metadata block marked free");
                }
                set_bit(&mut map, index, true);
                match runs.last_mut() {
                    Some(r) if r.0 + r.1 == block && r.1 < 32768 => r.1 += 1,
                    _ => runs.push((block, 1)),
                }
                left -= 1;
                free = free.checked_sub(1).ok_or(DAMAGED)?;
                tx.free_blocks = tx.free_blocks.checked_sub(1).ok_or(DAMAGED)?;
                if runs.len() > 4096 {
                    return Err("free space too fragmented");
                }
            }
            self.store_block_bitmap(tx, group, d, map, free)?;
        }
        if left != 0 {
            return Err(FULL);
        }
        Ok(runs)
    }

    pub(super) fn release(&self, tx: &mut Tx, start: u64, length: u64) -> Result<()> {
        let end = start.checked_add(length).ok_or(DAMAGED)?;
        if start < self.ext.first_data_block || end > self.ext.blocks {
            return Err(DAMAGED);
        }
        let mut block = start;
        while block < end {
            let group = ((block - self.ext.first_data_block) / self.ext.blocks_per_group as u64) as u32;
            let d = self.descriptor(tx, group)?;
            if self.flags_of(&d) & BLOCK_UNINIT != 0 {
                return Err(DAMAGED);
            }
            let mut map = self.block_bitmap(tx, group, &d)?;
            let mut free = self.free_blocks_of(&d);
            let first = self.group_start(group);
            let stop = end.min(first + self.blocks_in_group(group) as u64);
            while block < stop {
                let index = (block - first) as usize;
                if self.is_reserved(block) || !bit(&map, index) {
                    return Err("damaged ext4: file uses a free or metadata block");
                }
                set_bit(&mut map, index, false);
                free += 1;
                tx.free_blocks = tx.free_blocks.saturating_add(1);
                block += 1;
            }
            self.store_block_bitmap(tx, group, d, map, free)?;
        }
        Ok(())
    }
}
