//! Writing one transaction to the journal. The log is empty between transactions (each one is checkpointed before
//! the next), so it always starts at the first block and needs no revoke records.

use super::*;

impl Journal {
    pub(super) fn tag_bytes(&self) -> usize {
        if self.incompat & CSUM_V3 != 0 {
            return 16;
        }
        let wide = if self.incompat & BIT64 != 0 { 4 } else { 0 };
        8 + wide + if self.incompat & CSUM_V2 != 0 { 2 } else { 0 }
    }

    fn tags_per_block(&self, block_size: usize) -> usize {
        // header, the UUID behind the first tag, the checksum at the end
        (block_size - 12 - 16 - 4) / self.tag_bytes()
    }

    /// Can a transaction of `blocks` metadata blocks be logged at all?
    pub(in super::super) fn fits(&self, block_size: usize, blocks: usize) -> bool {
        let need = blocks + blocks.div_ceil(self.tags_per_block(block_size)) + 1;
        need <= (self.length - self.first) as usize
    }

    /// Writes descriptors and block copies and marks the log as started (not flushed, not committed).
    pub(in super::super) fn log(&mut self, ext: &Ext4, blocks: &[(u64, &[u8])]) -> Result<()> {
        let bs = ext.block_size;
        if !self.fits(bs, blocks.len()) {
            return Err("change too large for the ext4 journal");
        }
        if self.incompat & BIT64 == 0 && blocks.iter().any(|b| b.0 > u32::MAX as u64) {
            return Err(DAMAGED);
        }
        let sequence = self.sequence();
        let mut at = self.first;
        for group in blocks.chunks(self.tags_per_block(bs)) {
            let mut descriptor = alloc::vec![0u8; bs];
            header(&mut descriptor, DESCRIPTOR, sequence);
            let descriptor_at = at;
            let mut tag = 12;
            for (i, &(target, data)) in group.iter().enumerate() {
                at += 1;
                let mut copy = data.to_vec();
                let mut flags = if i == 0 { 0 } else { SAME_UUID };
                if be32(&copy, 0) == MAGIC {
                    // would look like a journal block to recovery
                    copy[..4].fill(0);
                    flags |= ESCAPE;
                }
                if i == group.len() - 1 {
                    flags |= LAST_TAG;
                }
                self.put_tag(&mut descriptor[tag..], target, flags, self.data_sum(sequence, &copy));
                tag += self.tag_bytes();
                if i == 0 {
                    descriptor[tag..tag + 16].copy_from_slice(&self.superblock[0x30..0x40]);
                    tag += 16;
                }
                self.write(ext, at, &copy)?;
            }
            if self.checksums() {
                let sum = crc32c::update(self.seed, &descriptor);
                put32(&mut descriptor, bs - 4, sum);
            }
            self.write(ext, descriptor_at, &descriptor)?;
            at += 1;
        }
        self.set_log(ext, self.first, sequence)
    }

    /// The commit block behind what `log` wrote. Call only after that was flushed.
    pub(in super::super) fn commit(&mut self, ext: &Ext4, blocks: usize, time: u32) -> Result<()> {
        let bs = ext.block_size;
        let used = blocks + blocks.div_ceil(self.tags_per_block(bs));
        let mut block = alloc::vec![0u8; bs];
        header(&mut block, COMMIT, self.sequence());
        put32(&mut block, 0x34, time); // low half of the commit time
        if self.checksums() {
            let sum = crc32c::update(self.seed, &block);
            put32(&mut block, 0x10, sum);
        }
        self.write(ext, self.first + used as u32, &block)
    }

    /// Marks the log as empty after the checkpoint (not flushed).
    pub(in super::super) fn clear(&mut self, ext: &Ext4) -> Result<()> {
        let next = self.sequence().wrapping_add(1);
        self.set_log(ext, 0, next)
    }

    fn put_tag(&self, tag: &mut [u8], target: u64, flags: u32, sum: u32) {
        put32(tag, 0, target as u32);
        if self.incompat & CSUM_V3 != 0 {
            put32(tag, 4, flags);
            put32(tag, 8, (target >> 32) as u32);
            put32(tag, 12, sum);
            return;
        }
        tag[4..6].copy_from_slice(&(sum as u16).to_be_bytes()); // zero without checksums
        tag[6..8].copy_from_slice(&(flags as u16).to_be_bytes());
        if self.incompat & BIT64 != 0 {
            put32(tag, 8, (target >> 32) as u32);
        }
    }

    pub(super) fn data_sum(&self, sequence: u32, data: &[u8]) -> u32 {
        if !self.checksums() {
            return 0;
        }
        crc32c::update(crc32c::update(self.seed, &sequence.to_be_bytes()), data)
    }
}
