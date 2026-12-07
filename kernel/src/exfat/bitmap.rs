//! Volume state, the allocation bitmap and ownership checks.

use super::*;

impl ExFat {
    pub(super) fn writable_check(&self) -> Result<()> {
        if !self.writable {
            return Err("read-only (use: mount <volume> -w)");
        }
        if self.failed {
            return Err("an earlier write failed: check the volume before writing again");
        }
        Ok(())
    }

    pub(super) fn set_volume_state(&mut self, dirty: bool) -> Result<()> {
        let mut s = [0u8; 512];
        self.volume.read(0, &mut s)?;
        let flags = rd16(&s, 106) & !(VOLUME_DIRTY | CLEAR_TO_ZERO);
        wr16(&mut s, 106, if dirty { flags | VOLUME_DIRTY } else { flags });
        if !dirty {
            s[112] = ((self.clusters - self.free) as u64 * 100 / self.clusters as u64) as u8;
        }
        self.put(0, &s)?;
        self.volume.flush()
    }

    /// Must be called before the first change of an operation.
    pub(super) fn begin(&mut self) -> Result<()> {
        self.dirty = true;
        self.set_volume_state(true)
    }

    /// Ends an operation: clean again only if everything in it worked.
    pub(super) fn finish(&mut self, result: Result<()>) -> Result<()> {
        if !self.dirty {
            return result;
        }
        let result = result.and_then(|()| self.volume.flush()).and_then(|()| self.set_volume_state(false));
        match result {
            Ok(()) => self.dirty = false,
            Err(_) => self.failed = true,
        }
        result
    }

    pub(super) fn used(&self, c: u32) -> bool {
        let bit = (c - 2) as usize;
        self.bitmap[bit / 8] & 1 << (bit % 8) != 0
    }

    /// Changes the bitmap bits of `clusters` and writes the touched sectors.
    pub(super) fn mark(&mut self, clusters: &[u32], used: bool) -> Result<()> {
        let mut sectors = Vec::new();
        for &c in clusters {
            if !self.valid(c) {
                return Err("damaged allocation");
            }
            if self.used(c) != used {
                let bit = (c - 2) as usize;
                self.bitmap[bit / 8] ^= 1 << (bit % 8);
                self.free = if used { self.free - 1 } else { self.free + 1 };
                if sectors.last() != Some(&(bit / 4096)) {
                    sectors.push(bit / 4096);
                }
            }
        }
        sectors.sort_unstable();
        sectors.dedup();
        for n in sectors {
            let per = self.cluster_sectors as usize;
            let c = *self.bitmap_clusters.get(n / per).ok_or("damaged allocation bitmap")?;
            let mut s = [0u8; 512];
            self.volume.read(self.cluster_sector(c) + (n % per) as u64, &mut s)?;
            let from = n * 512;
            let len = (self.bitmap.len() - from).min(512);
            s[..len].copy_from_slice(&self.bitmap[from..from + len]);
            self.put(self.cluster_sector(c) + (n % per) as u64, &s)?;
        }
        Ok(())
    }

    /// Picks `count` free clusters, as one run if there is one. Changes nothing.
    pub(super) fn pick(&self, count: usize) -> Result<(Vec<u32>, bool)> {
        if count > self.free as usize {
            return Err("disk full");
        }
        if count == 0 {
            return Ok((Vec::new(), false));
        }
        let mut run = 0;
        for c in 2..self.clusters + 2 {
            run = if self.used(c) { 0 } else { run + 1 };
            if run == count {
                return Ok(((c - (count as u32 - 1)..=c).collect(), true));
            }
        }
        let scattered: Vec<u32> = (2..self.clusters + 2).filter(|&c| !self.used(c)).take(count).collect();
        if scattered.len() != count {
            return Err("disk full");
        }
        Ok((scattered, false))
    }

    /// The clusters an existing file or directory occupies, checked before
    /// anything is changed so that damage cannot free the wrong ones.
    pub(super) fn owned(&mut self, s: &Stream) -> Result<Vec<u32>> {
        if s.length == 0 {
            return Ok(Vec::new());
        }
        let clusters = self.stream_clusters(s)?;
        if clusters.iter().any(|&c| !self.used(c) || self.system.contains(&c)) {
            return Err("damaged allocation: check the volume");
        }
        Ok(clusters)
    }
}
