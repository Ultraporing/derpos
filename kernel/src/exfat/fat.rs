//! Cluster geometry, the FAT, cluster chains and reading whole cluster runs.

use super::*;

impl ExFat {
    pub(super) fn cluster_bytes(&self) -> usize {
        self.cluster_sectors as usize * 512
    }

    pub(super) fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    pub(super) fn cluster_sector(&self, c: u32) -> u64 {
        self.heap_start + (c - 2) as u64 * self.cluster_sectors as u64
    }

    pub(super) fn put(&self, lba: u64, data: &[u8]) -> Result<()> {
        if !self.writable {
            return Err("write refused");
        }
        VOLUME_WRITES.fetch_add(1, Ordering::AcqRel); // before the write: a failed one may have changed things
        self.volume.write(lba, data)
    }

    // ---- FAT and cluster chains ----

    pub(super) fn fat_get(&mut self, c: u32) -> Result<u32> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        let lba = self.fat_start + c as u64 / 128;
        let sector = match self.fat_cache {
            Some((cached, sector)) if cached == lba => sector,
            _ => {
                let mut sector = [0u8; 512];
                self.volume.read(lba, &mut sector)?;
                self.fat_cache = Some((lba, sector));
                sector
            }
        };
        Ok(rd32(&sector, (c % 128) as usize * 4))
    }

    /// Writes the FAT entries that chain `clusters` together.
    pub(super) fn fat_link(&mut self, clusters: &[u32]) -> Result<()> {
        self.fat_cache = None;
        let mut sector = [0u8; 512];
        let mut loaded = None;
        for (i, &c) in clusters.iter().enumerate() {
            if !self.valid(c) {
                return Err("damaged cluster chain");
            }
            let lba = self.fat_start + c as u64 / 128;
            if loaded != Some(lba) {
                if let Some(old) = loaded {
                    self.put(old, &sector)?;
                }
                self.volume.read(lba, &mut sector)?;
                loaded = Some(lba);
            }
            wr32(&mut sector, (c % 128) as usize * 4, clusters.get(i + 1).copied().unwrap_or(END_OF_CHAIN));
        }
        if let Some(lba) = loaded {
            self.put(lba, &sector)?;
        }
        Ok(())
    }

    /// The first `count` clusters of an allocation.
    pub(super) fn extent(&mut self, first: u32, count: u64, contiguous: bool) -> Result<Vec<u32>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        if count > self.clusters as u64 || !self.valid(first) {
            return Err("damaged allocation");
        }
        let count = count as u32;
        if contiguous {
            if count > self.clusters - (first - 2) {
                return Err("damaged allocation");
            }
            return Ok((first..=first + (count - 1)).collect());
        }
        let mut out = Vec::new();
        let mut c = first;
        loop {
            if !self.valid(c) {
                return Err("damaged cluster chain");
            }
            out.push(c);
            if out.len() == count as usize {
                return Ok(out);
            }
            c = self.fat_get(c)?;
        }
    }

    /// A whole chain, for the structures that have no length (the root).
    pub(super) fn whole_chain(&mut self, mut c: u32, limit: u64) -> Result<Vec<u32>> {
        let limit = limit.min(self.clusters as u64) as usize;
        let mut out = Vec::new();
        while c != END_OF_CHAIN {
            if !self.valid(c) || out.len() >= limit {
                return Err("damaged cluster chain");
            }
            out.push(c);
            c = self.fat_get(c)?;
        }
        Ok(out)
    }

    pub(super) fn stream_clusters(&mut self, s: &Stream) -> Result<Vec<u32>> {
        self.extent(s.first, s.length.div_ceil(self.cluster_bytes() as u64), s.contiguous)
    }

    /// Reads `buf` (a multiple of 512 bytes) from the clusters, in runs.
    pub(super) fn read_clusters(&self, clusters: &[u32], buf: &mut [u8]) -> Result<()> {
        let bytes = self.cluster_bytes();
        let (mut done, mut i) = (0, 0);
        while done < buf.len() {
            let first = *clusters.get(i).ok_or("damaged allocation")?;
            let mut run = 1;
            while run * bytes < buf.len() - done && clusters.get(i + run).is_some_and(|&c| c == first + run as u32) {
                run += 1;
            }
            let len = (run * bytes).min(buf.len() - done);
            self.volume.read(self.cluster_sector(first), &mut buf[done..done + len])?;
            done += len;
            i += run;
        }
        Ok(())
    }

    // ---- directories ----

    pub(super) fn load_dir(&mut self, clusters: Vec<u32>, contiguous: bool, owner: Option<Owner>) -> Result<Dir> {
        let size = (clusters.len() as u64).saturating_mul(self.cluster_bytes() as u64);
        if size > MAX_DIR {
            return Err("directory too large");
        }
        let mut data = alloc::vec![0u8; size as usize];
        self.read_clusters(&clusters, &mut data)?;
        Ok(Dir { data, clusters, contiguous, owner })
    }

    pub(super) fn root_dir(&mut self) -> Result<Dir> {
        let clusters = self.whole_chain(self.root, MAX_DIR / self.cluster_bytes() as u64)?;
        self.load_dir(clusters, false, None)
    }
}
