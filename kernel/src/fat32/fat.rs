//! FAT access, cluster chains and allocation.

use super::*;

impl Fat32 {
    pub(super) fn sector(&self, lba: u64) -> Result<[u8; 512]> {
        let mut s = [0u8; 512];
        self.volume.read(lba, &mut s)?;
        Ok(s)
    }

    pub(super) fn put(&self, lba: u64, data: &[u8]) -> Result<()> {
        if !self.writable || lba == 0 {
            return Err("write refused");
        }
        self.volume.write(lba, data)
    }

    pub(super) fn valid(&self, c: u32) -> bool {
        c >= 2 && c < self.clusters + 2
    }

    pub(super) fn cluster_sector(&self, c: u32) -> u64 {
        self.data_start + (c - 2) as u64 * self.spc as u64
    }

    pub(super) fn fat_get(&self, c: u32) -> Result<u32> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        Ok(rd32(&self.sector(self.fat_start + c as u64 / 128)?, (c % 128) as usize * 4) & 0x0FFF_FFFF)
    }

    pub(super) fn fat_set(&self, c: u32, value: u32) -> Result<()> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        let mut s = self.sector(self.fat_start + c as u64 / 128)?;
        let at = (c % 128) as usize * 4;
        let old = rd32(&s, at);
        wr32(&mut s, at, old & 0xF000_0000 | value);
        let result =
            (0..self.fats).try_for_each(|f| self.put(self.fat_start + f * self.fat_sectors + c as u64 / 128, &s));
        // a chain may have changed (also when a copy failed): no walk cursor taken before is used again
        FAT_WRITES.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
        result
    }

    /// The free cluster count is only a hint: mark it unknown.
    pub(super) fn invalidate_info(&mut self) -> Result<()> {
        if self.info_invalidated || self.info_sector == 0 {
            return Ok(());
        }
        let mut s = self.sector(self.info_sector)?;
        if rd32(&s, 0) == 0x4161_5252 && rd32(&s, 484) == 0x6141_7272 {
            wr32(&mut s, 488, u32::MAX);
            wr32(&mut s, 492, u32::MAX);
            self.put(self.info_sector, &s)?;
        }
        self.info_invalidated = true;
        Ok(())
    }

    pub(super) fn free_chain(&mut self, mut c: u32) {
        for _ in 0..self.clusters {
            if !self.valid(c) {
                return;
            }
            let Ok(next) = self.fat_get(c) else { return };
            if self.fat_set(c, 0).is_err() {
                return;
            }
            c = next;
        }
    }

    /// Allocates one cluster as end of chain and links it after `previous`.
    pub(super) fn allocate(&mut self, previous: Option<u32>) -> Result<u32> {
        self.allocate_from(previous, 2)
    }

    /// Like `allocate`, searching from cluster `start` on (a hint that avoids rescanning the front of the FAT).
    pub(super) fn allocate_from(&mut self, previous: Option<u32>, start: u32) -> Result<u32> {
        let start = start.max(2);
        let mut s = [0u8; 512];
        for c in start..self.clusters + 2 {
            if c % 128 == 0 || c == start {
                s = self.sector(self.fat_start + c as u64 / 128)?;
            }
            if rd32(&s, (c % 128) as usize * 4) & 0x0FFF_FFFF != 0 {
                continue;
            }
            self.invalidate_info()?;
            self.fat_set(c, 0x0FFF_FFFF)?;
            if let Some(p) = previous {
                self.fat_set(p, c)?;
            }
            return Ok(c);
        }
        Err("disk full")
    }

    pub(super) fn zero(&self, c: u32) -> Result<()> {
        for i in 0..self.spc as u64 {
            self.put(self.cluster_sector(c) + i, &[0; 512])?;
        }
        Ok(())
    }

    /// All clusters of a chain, bounded.
    pub(super) fn chain(&self, mut c: u32, limit: usize) -> Result<Vec<u32>> {
        let (mut out, mut held) = (Vec::new(), (u64::MAX, [0u8; 512]));
        while self.valid(c) && out.len() < limit {
            out.push(c);
            c = self.link(&mut held, c)?;
        }
        Ok(out)
    }

    /// The entry of `c` in the table, like `fat_get`; the table sector stays in `held` for the next call (it holds
    /// 128 entries), so following a chain does not read the same sector again for every cluster. Only for reading:
    /// `held` does not see changes of the table.
    pub(super) fn link(&self, held: &mut (u64, [u8; 512]), c: u32) -> Result<u32> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        let lba = self.fat_start + c as u64 / 128;
        if held.0 != lba {
            *held = (lba, self.sector(lba)?);
        }
        Ok(rd32(&held.1, (c % 128) as usize * 4) & 0x0FFF_FFFF)
    }
}
