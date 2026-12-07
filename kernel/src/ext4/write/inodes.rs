//! Inode records, inode bitmaps and inode allocation.

use super::*;

impl Writer {
    pub(super) fn inode_place(&self, tx: &Tx, number: u32) -> Result<(u64, usize)> {
        if number < 1 || number > self.ext.inodes {
            return Err(DAMAGED);
        }
        let index = (number - 1) % self.ext.inodes_per_group;
        let d = self.descriptor(tx, (number - 1) / self.ext.inodes_per_group)?;
        let offset = index as usize * self.ext.inode_size;
        let block = self.locations(&d)[2] + (offset / self.bs()) as u64;
        Ok((block, offset % self.bs()))
    }

    /// Seed for checksums of things that belong to an inode.
    pub(super) fn inode_seed(&self, node: &Node) -> u32 {
        let c = crc32c::update(self.seed, &node.number.to_le_bytes());
        crc32c::update(c, &node.generation().to_le_bytes())
    }

    /// (checksum, whether the high half is stored)
    pub(super) fn inode_checksum(&self, node: &Node) -> (u32, bool) {
        let mut raw = node.raw.clone();
        let high = raw.len() > 128 && rd16(&raw, 0x80) >= 4;
        wr16(&mut raw, 0x7C, 0);
        if high {
            wr16(&mut raw, 0x82, 0);
        }
        (crc32c::update(self.inode_seed(node), &raw), high)
    }

    pub(super) fn load(&self, tx: &Tx, number: u32) -> Result<Node> {
        let (block, at) = self.inode_place(tx, number)?;
        let data = self.peek(tx, block)?;
        let node = Node { number, raw: data[at..at + self.ext.inode_size].to_vec() };
        if self.metadata_csum() {
            let (sum, high) = self.inode_checksum(&node);
            let stored = split16(&node.raw, 0x7C, high.then_some(0x82));
            if stored != if high { sum } else { sum & 0xFFFF } {
                return Err(CHECKSUM);
            }
        }
        Ok(node)
    }

    pub(super) fn store(&self, tx: &mut Tx, node: &mut Node) -> Result<()> {
        if self.metadata_csum() {
            let (sum, high) = self.inode_checksum(node);
            set_split16(&mut node.raw, 0x7C, high.then_some(0x82), sum);
        }
        let (block, at) = self.inode_place(tx, node.number)?;
        self.get(tx, block)?[at..at + node.raw.len()].copy_from_slice(&node.raw);
        Ok(())
    }

    pub(super) fn inode_bitmap(&self, tx: &Tx, d: &[u8]) -> Result<Vec<u8>> {
        let per = self.ext.inodes_per_group as usize;
        let map = if self.flags_of(d) & INODE_UNINIT != 0 {
            let mut map = alloc::vec![0u8; self.bs()];
            for i in per..self.bs() * 8 {
                set_bit(&mut map, i, true);
            }
            map
        } else {
            let map = self.peek(tx, self.locations(d)[1])?;
            if !self.bitmap_checksum_ok(d, &map, self.ext.inodes_per_group, 0x1A, 0x3A) {
                return Err(CHECKSUM);
            }
            map
        };
        if (0..per).filter(|&i| !bit(&map, i)).count() != self.free_inodes_of(d) as usize {
            return Err("damaged ext4: inode bitmap and free count disagree");
        }
        Ok(map)
    }

    /// A new, zeroed inode record with its number and generation.
    pub(super) fn allocate_inode(&self, tx: &mut Tx, goal: u32, directory: bool) -> Result<Node> {
        let per = self.ext.inodes_per_group;
        for i in 0..self.groups {
            let group = ((goal as u64 + i as u64) % self.groups as u64) as u32;
            let mut d = self.descriptor(tx, group)?;
            let free = self.free_inodes_of(&d);
            if free == 0 {
                continue;
            }
            let mut map = self.inode_bitmap(tx, &d)?;
            let found = (0..per).find(|&i| {
                !bit(&map, i as usize) && group as u64 * per as u64 + i as u64 + 1 >= self.first_inode as u64
            });
            let Some(index) = found else { continue };
            let number = group * per + index + 1;
            let flags = self.flags_of(&d);
            // Inodes past `used` have never been written.
            let used = if !self.group_csum() {
                per
            } else if flags & INODE_UNINIT != 0 {
                0
            } else {
                per.checked_sub(self.unused_inodes_of(&d)).ok_or(DAMAGED)?
            };
            if index > used && flags & INODE_ZEROED == 0 {
                return Err(DAMAGED);
            }
            let (block, at) = self.inode_place(tx, number)?;
            let old = &self.peek(tx, block)?[at..at + self.ext.inode_size];
            if index < used && rd16(old, 0x1A) != 0 && rd32(old, 0x14) == 0 {
                return Err("damaged ext4: live inode marked free");
            }
            let generation = rd32(old, 0x64).wrapping_add((crate::cpu::rdtsc() as u32) | 1);

            set_bit(&mut map, index as usize, true);
            tx.free_inodes = tx.free_inodes.checked_sub(1).ok_or(DAMAGED)?;
            set_split16(&mut d, 0x0E, self.wide().then_some(0x2E), free - 1);
            if directory {
                let n = self.directories_of(&d).saturating_add(1);
                set_split16(&mut d, 0x10, self.wide().then_some(0x30), n);
            }
            if self.group_csum() {
                wr16(&mut d, 0x12, flags & !INODE_UNINIT);
                if index >= used {
                    set_split16(&mut d, 0x1C, self.wide().then_some(0x32), per - index - 1);
                }
            }
            self.set_bitmap_checksum(&mut d, &map, per, 0x1A, 0x3A);
            tx.blocks.insert(self.locations(&d)[1], map);
            self.set_descriptor(tx, group, d)?;

            let size = self.ext.inode_size;
            let mut node = Node { number, raw: alloc::vec![0u8; size] };
            wr32(&mut node.raw, 0x64, generation);
            if size > 128 {
                let wanted = rd16(&self.superblock, 0x15E) as usize;
                let extra = if wanted == 0 { 32 } else { wanted };
                wr16(&mut node.raw, 0x80, (extra.min(size - 128) & !3) as u16);
                if size >= 0x94 && extra >= 20 {
                    wr32(&mut node.raw, 0x90, self.time); // creation time
                }
            }
            wr32(&mut node.raw, 0x08, self.time);
            node.touch(self.time, true);
            return Ok(node);
        }
        Err("no free inodes")
    }

    pub(super) fn release_inode(&self, tx: &mut Tx, number: u32, directory: bool) -> Result<()> {
        let per = self.ext.inodes_per_group;
        let (group, index) = ((number - 1) / per, (number - 1) % per);
        let mut d = self.descriptor(tx, group)?;
        let mut map = self.inode_bitmap(tx, &d)?;
        if !bit(&map, index as usize) {
            return Err(DAMAGED);
        }
        set_bit(&mut map, index as usize, false);
        tx.free_inodes = tx.free_inodes.saturating_add(1);
        let free = self.free_inodes_of(&d) + 1;
        set_split16(&mut d, 0x0E, self.wide().then_some(0x2E), free);
        if directory {
            let n = self.directories_of(&d).checked_sub(1).ok_or(DAMAGED)?;
            set_split16(&mut d, 0x10, self.wide().then_some(0x30), n);
        }
        self.set_bitmap_checksum(&mut d, &map, per, 0x1A, 0x3A);
        tx.blocks.insert(self.locations(&d)[1], map);
        self.set_descriptor(tx, group, d)
    }
}
