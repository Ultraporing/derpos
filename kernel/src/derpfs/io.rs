//! Disk I/O and the node cache.

use super::*;

impl DerpFs {
    // ------------------------------------------------------------ disk I/O

    pub(super) fn check_range(&self, block: u64, bytes: usize) -> Result<()> {
        let count = (bytes / BS) as u64;
        if count == 0 || count > 65536 || block >= self.total || count > self.total - block {
            return Err("damaged DerpFS volume (block out of range)");
        }
        Ok(())
    }

    pub(super) fn read_blocks(&self, block: u64, buf: &mut [u8]) -> Result<()> {
        self.check_range(block, buf.len())?;
        self.volume.read(block * SPB, buf)
    }

    pub(super) fn write_blocks(&self, block: u64, buf: &[u8]) -> Result<()> {
        self.check_range(block, buf.len())?;
        if !self.writable || block < 1 {
            return Err("read-only");
        }
        self.volume.write(block * SPB, buf)
    }

    // ------------------------------------------------------------ node cache

    pub(super) fn node(&self, i: usize) -> &[u8] {
        &self.cache[i * BS..(i + 1) * BS]
    }

    pub(super) fn node_mut(&mut self, i: usize) -> &mut [u8] {
        &mut self.cache[i * BS..(i + 1) * BS]
    }

    /// A free or least recently used clean entry. Dirty entries stay until commit.
    pub(super) fn cache_slot(&mut self) -> Result<usize> {
        if let Some(i) = self.slots.iter().position(|s| !s.valid) {
            return Ok(i);
        }
        let clock = self.clock;
        let best = (0..CACHE_SIZE)
            .filter(|&i| !self.slots[i].dirty)
            .max_by_key(|&i| clock.wrapping_sub(self.slots[i].stamp))
            .ok_or("transaction too large")?;
        self.slots[best].valid = false;
        Ok(best)
    }

    pub(super) fn cache_forget(&mut self, start: u64, count: u64) {
        for s in &mut self.slots {
            if s.valid && s.block >= start && s.block - start < count {
                s.valid = false;
                s.dirty = false;
            }
        }
    }

    pub(super) fn touch(&mut self, i: usize) {
        self.clock = self.clock.wrapping_add(1);
        self.slots[i].stamp = self.clock;
    }

    /// The cache slot of the verified node. A slot that is not dirty may be
    /// reused by the next call that loads or creates a node.
    pub(super) fn node_get(&mut self, block: u64, generation: u64, level: usize) -> Result<usize> {
        if block < self.fixed || block >= self.total || level >= MAX_HEIGHT {
            return Err(BAD_POINTER);
        }
        let i = match self.slots.iter().position(|s| s.valid && s.block == block) {
            Some(i) => i,
            None => {
                let i = self.cache_slot()?;
                self.check_range(block, BS)?;
                self.volume.read(block * SPB, &mut self.cache[i * BS..(i + 1) * BS])?;
                if !block_ok(self.node(i), block, T_NODE) || !node_valid(self.node(i), level) {
                    return Err("damaged DerpFS volume (node checksum or structure)");
                }
                // Nothing on disk can be newer than the committed state.
                if rd64(self.node(i), 16) > self.generation {
                    return Err("damaged DerpFS volume (node generation)");
                }
                self.slots[i] = Slot { block, stamp: 0, valid: true, dirty: false };
                i
            }
        };
        if rd64(self.node(i), 16) != generation || self.node(i)[25] as usize != level {
            return Err("damaged DerpFS volume (node generation)");
        }
        self.touch(i);
        Ok(i)
    }
}
