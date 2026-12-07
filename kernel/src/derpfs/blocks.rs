//! Block allocation from the bitmaps and deferred frees.

use super::*;

impl DerpFs {
    // ------------------------------------------------------------ allocation

    /// The byte of blocks b..b+8 as used by the working copy or either area.
    pub(super) fn used_byte(&self, b: u64) -> u8 {
        let at = (b >> 3) as usize;
        self.bits[at] | self.area[0][at] | self.area[1][at]
    }

    /// Free in the working bitmap and in both on-disk areas.
    pub(super) fn block_free(&self, b: u64) -> bool {
        self.used_byte(b) >> (b & 7) & 1 == 0
    }

    /// Returns (first block, count) with 1 <= count <= want.
    pub(super) fn alloc_blocks(&mut self, want: u64) -> Result<(u64, u64)> {
        let span = self.total - self.fixed;
        let (mut b, mut n) = (self.cursor, 0);
        while n < span {
            if b >= self.total || b < self.fixed {
                b = self.fixed;
            }
            if b & 7 == 0 && b + 8 <= self.total && self.used_byte(b) == 0xFF {
                n += 8;
                b += 8;
                continue;
            }
            if self.block_free(b) {
                let mut len = 1;
                while len < want && b + len < self.total && self.block_free(b + len) {
                    len += 1;
                }
                for i in 0..len {
                    bit_put(&mut self.bits, b + i, true);
                }
                self.work.used = self.work.used.saturating_add(len);
                self.cache_forget(b, len);
                self.cursor = b + len;
                return Ok((b, len));
            }
            n += 1;
            b += 1;
        }
        Err(DISK_FULL)
    }

    /// Releases blocks of the committed state at the next commit.
    pub(super) fn pend_free(&mut self, start: u64, count: u64) -> Result<()> {
        if start < self.fixed || start >= self.total || count > self.total - start {
            return Err("damaged DerpFS volume (bad block range)");
        }
        self.pending.try_reserve(1).map_err(|_| NO_MEMORY)?;
        self.pending.push((start, count));
        Ok(())
    }

    /// Frees a tree node: at once if this transaction wrote it, else at commit.
    pub(super) fn free_node(&mut self, block: u64, generation: u64) -> Result<()> {
        if generation != self.txn {
            return self.pend_free(block, 1);
        }
        if block < self.fixed || block >= self.total {
            return Err(BAD_POINTER);
        }
        bit_put(&mut self.bits, block, false);
        self.work.used = self.work.used.saturating_sub(1);
        self.cache_forget(block, 1);
        Ok(())
    }

    /// A new, empty, dirty node owned by this transaction: (slot, block).
    pub(super) fn node_new(&mut self, level: usize) -> Result<(usize, u64)> {
        let (block, _) = self.alloc_blocks(1)?;
        let i = self.cache_slot()?;
        let txn = self.txn;
        let n = self.node_mut(i);
        n.fill(0);
        wr64(n, 8, block);
        wr64(n, 16, txn);
        n[24] = T_NODE;
        n[25] = level as u8;
        self.slots[i] = Slot { block, stamp: 0, valid: true, dirty: true };
        self.touch(i);
        Ok((i, block))
    }
}
