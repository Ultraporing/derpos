//! Transactions: superblock writing, commit and abort.

use super::*;

impl DerpFs {
    // ------------------------------------------------------------ transactions

    pub(super) fn txn_abort(&mut self) {
        for s in &mut self.slots {
            if s.dirty {
                s.valid = false;
                s.dirty = false;
            }
        }
        self.bits.copy_from_slice(&self.area[self.slot]);
        self.pending.clear();
        self.work = self.committed;
    }

    pub(super) fn super_block(&self, slot: usize) -> Block {
        let mut b = [0u8; BS];
        let nb = self.nb as u64;
        b[32..40].copy_from_slice(FS_MAGIC);
        wr32(&mut b, 40, 1);
        wr32(&mut b, 44, BS as u32);
        wr64(&mut b, 48, self.total);
        wr64(&mut b, 56, AREA0);
        wr64(&mut b, 64, AREA0 + nb);
        wr32(&mut b, 72, self.nb as u32);
        wr32(&mut b, 76, slot as u32);
        wr64(&mut b, 80, self.work.root);
        wr64(&mut b, 88, self.work.root_gen);
        wr32(&mut b, 96, self.work.height as u32);
        wr32(&mut b, 100, self.summary);
        wr64(&mut b, 104, self.work.next_oid);
        wr64(&mut b, 112, self.work.used);
        b[120..136].copy_from_slice(&self.uuid);
        b[136..168].copy_from_slice(&self.label);
        seal(&mut b, 1 + slot as u64, self.txn, T_SUPER);
        b
    }

    /// Nodes, then the bitmap area of the other slot, then its superblock.
    pub(super) fn write_commit(&mut self) -> Result<()> {
        for i in 0..CACHE_SIZE {
            let s = self.slots[i];
            if !s.valid || !s.dirty {
                continue;
            }
            let txn = self.txn;
            seal(self.node_mut(i), s.block, txn, T_NODE); // keeps level and nitems
            self.write_blocks(s.block, self.node(i))?;
            self.slots[i].dirty = false;
        }
        for &(start, count) in &self.pending {
            for block in start..start + count {
                if bit_get(&self.bits, block) {
                    bit_put(&mut self.bits, block, false);
                    self.work.used = self.work.used.saturating_sub(1);
                }
            }
        }
        self.pending.clear();

        let s = self.slot ^ 1;
        let first = AREA0 + (s * self.nb) as u64;
        let mut scratch = [0u8; BS];
        for i in 0..self.nb {
            let range = i * BMB_BYTES..(i + 1) * BMB_BYTES;
            if self.area_valid[s] && self.bits[range.clone()] == self.area[s][range.clone()] {
                continue;
            }
            scratch[..HDR].fill(0);
            scratch[HDR..].copy_from_slice(&self.bits[range.clone()]);
            seal(&mut scratch, first + i as u64, self.txn, T_BITMAP);
            self.write_blocks(first + i as u64, &scratch)?;
            self.area[s][range].copy_from_slice(&scratch[HDR..]);
            self.area_crc[s][i * 4..i * 4 + 4].copy_from_slice(&scratch[4..8]);
        }
        self.summary = crc32c(&self.area_crc[s]);
        // Everything must be on the medium before the superblock refers to it.
        self.volume.flush()?;
        let sb = self.super_block(s);
        self.write_blocks(1 + s as u64, &sb)?;
        self.volume.flush()?;
        self.area_valid[s] = true;
        self.slot = s;
        self.generation = self.txn;
        self.committed = self.work;
        Ok(())
    }

    pub(super) fn commit(&mut self) -> Result<()> {
        // After a failure the disk holds the old state (or, if only the last
        // flush failed, the new one); this session cannot continue.
        self.write_commit().inspect_err(|_| self.failed = true)
    }

    pub(super) fn begin(&mut self) -> Result<()> {
        self.txn = self.generation.checked_add(1).ok_or("damaged DerpFS volume (generation)")?;
        Ok(())
    }

    /// Runs one operation as one transaction.
    pub(super) fn transaction(&mut self, body: impl Fn(&mut DerpFs) -> Result<()>) -> Result<()> {
        if !self.writable {
            return Err("read-only (use: mount <volume> -w)");
        }
        if self.failed {
            return Err("an earlier write failed: remount the volume");
        }
        let mut retried = false;
        loop {
            self.begin()?;
            self.secure = false;
            let Err(error) = body(self).and_then(|()| self.commit_txn()) else { return Ok(()) };
            if self.failed {
                return Err(error);
            }
            self.txn_abort();
            if retried || error != DISK_FULL {
                return Err(error);
            }
            // Blocks freed by the previous operation are still held by the
            // older superblock. Committing the current state once more into
            // that slot releases them; then try again.
            retried = true;
            self.begin()?;
            self.commit()?;
        }
    }
}
