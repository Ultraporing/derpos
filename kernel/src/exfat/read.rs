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
        self.follow(s, (0, s.first), idx)
    }

    /// Cluster number `idx`, following the chain from `from` (a cluster number of the file and that cluster) if
    /// it is not behind `idx`, else from the start.
    fn follow(&mut self, s: &Stream, from: (u64, u32), idx: u64) -> Result<u32> {
        if !self.valid(s.first) || idx >= self.clusters as u64 {
            return Err("damaged allocation");
        }
        if s.contiguous {
            let c = s.first as u64 + idx;
            return if c < self.clusters as u64 + 2 { Ok(c as u32) } else { Err("damaged allocation") };
        }
        let (at, mut c) = if from.0 <= idx { from } else { (0, s.first) };
        for _ in at..idx {
            c = self.step(c, false)?;
        }
        Ok(c)
    }

    /// The file to read from: the one read last if nothing was written since, else looked up.
    pub(super) fn recall(&mut self, path: &str) -> Result<Last> {
        let writes = VOLUME_WRITES.load(Ordering::Acquire);
        match self.last.take() {
            Some(last) if last.writes == writes && last.path == path => Ok(last),
            _ => {
                self.fat_cache = None; // another instance may have written the table
                let stream = self.locate(path)?.1.stream;
                Ok(Last { path: String::from(path), stream, index: 0, cluster: stream.first, writes })
            }
        }
    }

    /// Reads from `file` at `offset` and remembers how far its chain was followed.
    pub(super) fn read_range(&mut self, file: &mut Last, offset: u64, out: &mut [u8]) -> Result<usize> {
        let s = file.stream;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        if offset >= s.length || out.is_empty() {
            return Ok(0);
        }
        let n = out.len().min((s.length - offset) as usize);
        // Past the valid data length the file reads as zero.
        let disk = if offset < s.valid { n.min((s.valid - offset) as usize) } else { 0 };
        out[disk..n].fill(0);
        if disk == 0 {
            return Ok(n);
        }
        let cb = self.cluster_bytes();
        let mut index = offset / cb as u64;
        let mut c = self.follow(&s, (file.index, file.cluster), index)?;
        let (mut a, mut done) = ((offset % cb as u64) as usize, 0);
        while done < disk {
            // Clusters that follow each other are read in one go.
            let (mut last, mut avail, mut next) = (c, cb - a, 0);
            while done + avail < disk {
                next = self.step(last, s.contiguous)?;
                if next != last + 1 {
                    break;
                }
                (last, avail, index) = (next, avail + cb, index + 1);
            }
            let len = avail.min(disk - done);
            self.read_seg(c, a, &mut out[done..done + len])?;
            (file.index, file.cluster) = (index, last);
            done += len;
            (c, a, index) = (next, 0, index + 1);
        }
        Ok(n)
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
