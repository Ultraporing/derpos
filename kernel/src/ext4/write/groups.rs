//! Group descriptors and their checksums.

use super::*;

impl Writer {
    pub(super) fn descriptor_place(&self, group: u32) -> (u64, usize) {
        let per = (self.bs() / self.ext.descriptor_size) as u32;
        (self.ext.first_data_block + 1 + (group / per) as u64, (group % per) as usize * self.ext.descriptor_size)
    }

    pub(super) fn descriptor_checksum(&self, group: u32, d: &[u8]) -> u16 {
        if self.metadata_csum() {
            let mut c = crc32c::update(self.seed, &group.to_le_bytes());
            c = crc32c::update(c, &d[..0x1E]);
            c = crc32c::update(c, &[0, 0]);
            c = crc32c::update(c, &d[0x20..]);
            c as u16
        } else {
            let mut c = crc16(!0, &self.superblock[0x68..0x78]);
            c = crc16(c, &group.to_le_bytes());
            c = crc16(c, &d[..0x1E]);
            crc16(c, &d[0x20..])
        }
    }

    pub(super) fn descriptor(&self, tx: &Tx, group: u32) -> Result<Vec<u8>> {
        if group >= self.groups {
            return Err(DAMAGED);
        }
        let (block, at) = self.descriptor_place(group);
        let size = self.ext.descriptor_size;
        let d = match tx.blocks.get(&block) {
            Some(data) => data[at..at + size].to_vec(),
            None => self.ext.block(block)?[at..at + size].to_vec(),
        };
        if self.group_csum() && rd16(&d, 0x1E) != self.descriptor_checksum(group, &d) {
            return Err(CHECKSUM);
        }
        Ok(d)
    }

    pub(super) fn set_descriptor(&self, tx: &mut Tx, group: u32, mut d: Vec<u8>) -> Result<()> {
        if self.group_csum() {
            let sum = self.descriptor_checksum(group, &d);
            wr16(&mut d, 0x1E, sum);
        }
        let (block, at) = self.descriptor_place(group);
        self.get(tx, block)?[at..at + d.len()].copy_from_slice(&d);
        Ok(())
    }

    /// Block bitmap, inode bitmap, inode table.
    pub(super) fn locations(&self, d: &[u8]) -> [u64; 3] {
        [0usize, 4, 8].map(|at| rd32(d, at) as u64 | if self.wide() { (rd32(d, 0x20 + at) as u64) << 32 } else { 0 })
    }

    pub(super) fn free_blocks_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x0C, self.wide().then_some(0x2C))
    }
    pub(super) fn free_inodes_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x0E, self.wide().then_some(0x2E))
    }
    pub(super) fn directories_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x10, self.wide().then_some(0x30))
    }
    pub(super) fn unused_inodes_of(&self, d: &[u8]) -> u32 {
        split16(d, 0x1C, self.wide().then_some(0x32))
    }
    pub(super) fn flags_of(&self, d: &[u8]) -> u16 {
        if self.group_csum() { rd16(d, 0x12) } else { 0 }
    }

    pub(super) fn bitmap_checksum_ok(&self, d: &[u8], map: &[u8], bits: u32, lo: usize, hi: usize) -> bool {
        if !self.metadata_csum() {
            return true;
        }
        let sum = crc32c::update(self.seed, &map[..bits as usize / 8]);
        let wide = self.ext.descriptor_size >= hi + 2;
        let mask = if wide { !0 } else { 0xFFFF };
        split16(d, lo, wide.then_some(hi)) == sum & mask
    }

    pub(super) fn set_bitmap_checksum(&self, d: &mut [u8], map: &[u8], bits: u32, lo: usize, hi: usize) {
        if self.metadata_csum() {
            let sum = crc32c::update(self.seed, &map[..bits as usize / 8]);
            let wide = self.ext.descriptor_size >= hi + 2;
            set_split16(d, lo, wide.then_some(hi), sum);
        }
    }
}
