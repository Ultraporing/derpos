//! Positional access to the clusters of a file.

use super::*;

impl ExFat {
    /// The cluster after `c` in a file's allocation.
    pub(super) fn step(&mut self, c: u32, contiguous: bool) -> Result<u32> {
        let next = if contiguous { c.wrapping_add(1) } else { self.fat_get(c)? };
        if self.valid(next) { Ok(next) } else { Err("damaged cluster chain") }
    }

    /// Cluster number `idx` of a file's allocation.
    pub(super) fn nth(&mut self, s: &Stream, idx: u64) -> Result<u32> {
        if !self.valid(s.first) || idx >= self.clusters as u64 {
            return Err("damaged allocation");
        }
        if s.contiguous {
            let c = s.first as u64 + idx;
            return if c < self.clusters as u64 + 2 { Ok(c as u32) } else { Err("damaged allocation") };
        }
        let mut c = s.first;
        for _ in 0..idx {
            c = self.step(c, false)?;
        }
        Ok(c)
    }

    /// Reads `out` from byte `a` of cluster `c`.
    pub(super) fn read_seg(&self, c: u32, a: usize, out: &mut [u8]) -> Result<()> {
        let lba = self.cluster_sector(c) + (a / 512) as u64;
        if a % 512 == 0 && out.len() % 512 == 0 {
            return self.volume.read(lba, out);
        }
        let mut buf = alloc::vec![0u8; (a % 512 + out.len()).div_ceil(512) * 512];
        self.volume.read(lba, &mut buf)?;
        out.copy_from_slice(&buf[a % 512..a % 512 + out.len()]);
        Ok(())
    }

    /// Writes file bytes `pos..pos + l` into cluster `c` at byte `a`. They come from `data`, which starts at
    /// file offset `offset`; everything outside of it is zero. `old`: the cluster already holds file data
    /// around the segment, which must stay.
    pub(super) fn write_seg(
        &self,
        c: u32,
        a: usize,
        l: usize,
        pos: u64,
        offset: u64,
        data: &[u8],
        old: bool,
    ) -> Result<()> {
        let lba = self.cluster_sector(c) + (a / 512) as u64;
        let inside = pos >= offset && pos + l as u64 <= offset + data.len() as u64;
        if a % 512 == 0 && l % 512 == 0 && inside {
            let from = (pos - offset) as usize;
            return self.put(lba, &data[from..from + l]);
        }
        let base = a % 512;
        let mut buf = alloc::vec![0u8; (base + l).div_ceil(512) * 512];
        if old {
            if base != 0 {
                self.volume.read(lba, &mut buf[..512])?;
            }
            if (base + l) % 512 != 0 {
                let last = buf.len() - 512;
                self.volume.read(lba + (last / 512) as u64, &mut buf[last..])?;
            }
        }
        let dst = &mut buf[base..base + l];
        dst.fill(0);
        let (lo, hi) = (pos.max(offset), (pos + l as u64).min(offset + data.len() as u64));
        if lo < hi {
            dst[(lo - pos) as usize..(hi - pos) as usize]
                .copy_from_slice(&data[(lo - offset) as usize..(hi - offset) as usize]);
        }
        self.put(lba, &buf)
    }

    /// The directory and entry of a file (not a directory) for reading.
    pub(super) fn locate(&mut self, path: &str) -> Result<(Dir, Entry)> {
        if path.split('/').all(str::is_empty) {
            return Err("is a directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & DIRECTORY != 0 {
            return Err("is a directory");
        }
        Ok((dir, e))
    }
}
