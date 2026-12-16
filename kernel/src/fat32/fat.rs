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
        self.put_table(c as u64 / 128, &s)
    }

    /// Writes sector `table` of the table to every copy of it.
    fn put_table(&self, table: u64, s: &[u8; 512]) -> Result<()> {
        let result = (0..self.fats).try_for_each(|f| self.put(self.fat_start + f * self.fat_sectors + table, s));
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

    /// Frees the chain that starts at `c`; each sector of the table is written once per stretch of the chain in it.
    pub(super) fn free_chain(&mut self, mut c: u32) {
        let mut left = self.clusters;
        while self.valid(c) && left > 0 {
            let table = c as u64 / 128;
            let Ok(mut s) = self.sector(self.fat_start + table) else { return };
            while self.valid(c) && c as u64 / 128 == table && left > 0 {
                let at = (c % 128) as usize * 4;
                let old = rd32(&s, at);
                wr32(&mut s, at, old & 0xF000_0000);
                (c, left) = (old & 0x0FFF_FFFF, left - 1);
            }
            if self.put_table(table, &s).is_err() {
                return;
            }
        }
    }

    /// Allocates one cluster as end of chain and links it after `previous`.
    pub(super) fn allocate(&mut self, previous: Option<u32>) -> Result<u32> {
        self.allocate_chain(previous, 2, 1).map(|c| c[0])
    }

    /// Allocates `count` clusters as one chain and links it after `previous`; the search starts at cluster `start`
    /// (where the file ends, so that it stays in one piece) and goes round the table. Each sector of the table is
    /// written once. The last sectors go out first and the link from `previous` last: a crash only loses clusters.
    pub(super) fn allocate_chain(&mut self, previous: Option<u32>, start: u32, count: usize) -> Result<Vec<u32>> {
        // (a damaged volume may have no clusters at all: the search is then empty)
        let (end, start) = (self.clusters + 2, start.min(self.clusters + 1).max(2));
        let mut found = Vec::new();
        found.try_reserve_exact(count.min(self.clusters as usize)).map_err(|_| "out of memory")?;
        let mut held = (u64::MAX, [0u8; 512]);
        for c in (start..end).chain(2..start) {
            if found.len() == count {
                break;
            }
            if self.link(&mut held, c)? == 0 {
                found.push(c);
            }
        }
        if found.len() < count || found.is_empty() {
            return Err("disk full");
        }
        self.invalidate_info()?;
        let mut upper = found.len();
        while upper > 0 {
            let table = found[upper - 1] / 128;
            let mut lower = upper - 1;
            while lower > 0 && found[lower - 1] / 128 == table {
                lower -= 1;
            }
            let result = self.sector(self.fat_start + table as u64).and_then(|mut s| {
                for i in lower..upper {
                    let at = (found[i] % 128) as usize * 4;
                    let next = found.get(i + 1).copied().unwrap_or(0x0FFF_FFFF);
                    let old = rd32(&s, at);
                    wr32(&mut s, at, old & 0xF000_0000 | next);
                }
                self.put_table(table as u64, &s)
            });
            if let Err(e) = result {
                for &c in &found[lower..] {
                    let _ = self.fat_set(c, 0);
                }
                return Err(e);
            }
            upper = lower;
        }
        if let Some(p) = previous {
            if let Err(e) = self.fat_set(p, found[0]) {
                for &c in &found {
                    let _ = self.fat_set(c, 0);
                }
                return Err(e);
            }
        }
        Ok(found)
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
