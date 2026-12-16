//! File data: reading, writing and shrinking.

use super::*;

/// The most one write of file data takes: also the size of the buffer a gap of zeros needs.
pub(super) const RUN_BYTES: u64 = 1 << 20;

impl Fat32 {
    pub(super) fn writable_check(&self) -> Result<()> {
        if self.writable { Ok(()) } else { Err("read-only (use: mount <volume> -w)") }
    }

    // ---- positional access ----

    pub(super) fn cluster_bytes(&self) -> u64 {
        self.spc as u64 * 512
    }

    /// The cluster after `c` in its chain; an error at the end or in a damaged chain.
    pub(super) fn step(&self, c: u32) -> Result<u32> {
        let next = self.fat_get(c)?;
        if self.valid(next) { Ok(next) } else { Err("damaged cluster chain") }
    }

    /// The cluster `n` links behind `c`. One sector of the table holds 128 links: it is fetched once, not per
    /// link (a seek far into a big file follows tens of thousands).
    pub(super) fn walk(&self, first: u32, n: u64) -> Result<u32> {
        let (mut c, mut from) = (first, 0);
        let writes = FAT_WRITES.load(core::sync::atomic::Ordering::Acquire);
        let (known, links, reached, seen) = self.cursor.get();
        if known == first && known != 0 && links <= n && seen == writes {
            (c, from) = (reached, links);
        }
        let mut held = (u64::MAX, [0u8; 512]);
        for _ in from..n {
            if !self.valid(c) {
                return Err("damaged cluster chain");
            }
            let lba = self.fat_start + c as u64 / 128;
            if held.0 != lba {
                held = (lba, self.sector(lba)?);
            }
            c = rd32(&held.1, (c % 128) as usize * 4) & 0x0FFF_FFFF;
        }
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        self.cursor.set((first, n, c, writes)); // a write during the walk has counted past `writes`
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
        // a run of zeros can be up to RUN_BYTES: an error, not a stop, when the memory is not there
        let size = (base + l).div_ceil(512) * 512;
        let mut buf = alloc::vec::Vec::new();
        buf.try_reserve_exact(size).map_err(|_| "out of memory")?;
        buf.resize(size, 0u8);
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

    /// A file that may be written to.
    pub(super) fn file_entry(&self, path: &str) -> Result<Entry> {
        let e = self.resolve(path)?;
        if e.attr & (DIRECTORY | READ_ONLY) != 0 {
            return Err("is a directory or write protected");
        }
        Ok(e)
    }

    /// Stores first cluster and size in the directory entry.
    pub(super) fn update_entry(&self, e: &Entry, cluster: u32, size: u32) -> Result<()> {
        let mut raw = self.dir_get(e.dir, e.index)?;
        wr16(&mut raw, 20, cluster >> 16);
        wr16(&mut raw, 26, cluster);
        wr32(&mut raw, 28, size);
        raw[11] |= ARCHIVE;
        let stamp = crate::clock::dos_stamp();
        wr16(&mut raw, 22, stamp & 0xFFFF);
        for at in [18, 24] {
            wr16(&mut raw, at, stamp >> 16);
        }
        self.dir_put(e.dir, e.index, &raw)
    }

    /// Writes `data` at `offset`, growing the chain if the file gets longer (a gap is filled with zeros).
    /// The directory entry is only touched when size or first cluster change.
    pub(super) fn write_core(&mut self, e: &Entry, offset: u64, data: &[u8]) -> Result<()> {
        let cb = self.cluster_bytes();
        let size = e.size as u64;
        let end = offset.checked_add(data.len() as u64).filter(|&n| n <= u32::MAX as u64).ok_or("file too large")?;
        let new_size = end.max(size);
        let (old_n, new_n) = (size.div_ceil(cb), new_size.div_ceil(cb));
        let mut first = if old_n == 0 { 0 } else { e.cluster };
        if new_n > old_n {
            let tail = if old_n > 0 { Some(self.walk(first, old_n - 1)?) } else { None };
            let new = self.allocate_chain(tail, tail.map_or(2, |t| t + 1), (new_n - old_n) as usize)?;
            if old_n == 0 {
                first = new[0];
            }
        }
        // Everything between the old end and the new data reads as zero.
        let from = offset.min(size);
        if from < end {
            let (mut idx, mut pos) = (from / cb, from);
            let mut c = self.walk(first, idx)?;
            let mut held = (u64::MAX, [0u8; 512]);
            loop {
                // clusters that follow each other on the disk go out as one write
                let (run, a, old) = (c, pos - idx * cb, idx < old_n);
                let mut l = (end - pos).min(cb - a);
                while pos + l < end {
                    let next = self.link(&mut held, c)?;
                    if !self.valid(next) {
                        return Err("damaged cluster chain");
                    }
                    let adjacent = next == c + 1 && l < RUN_BYTES && (idx + 1 < old_n) == old;
                    (c, idx) = (next, idx + 1);
                    if !adjacent {
                        break;
                    }
                    l += (end - pos - l).min(cb);
                }
                self.write_seg(run, a as usize, l as usize, pos, offset, data, old)?;
                pos += l;
                if pos >= end {
                    break;
                }
            }
        }
        if first != e.cluster || new_size != size {
            self.update_entry(e, first, new_size as u32)?;
        }
        Ok(())
    }

    /// Cuts the file to `len` bytes (less than its size) and frees the clusters behind.
    pub(super) fn shrink(&mut self, e: &Entry, len: u64) -> Result<()> {
        let new_n = len.div_ceil(self.cluster_bytes());
        if new_n == 0 {
            self.update_entry(e, 0, 0)?;
            self.invalidate_info()?;
            self.free_chain(e.cluster);
            return Ok(());
        }
        let tail = self.walk(e.cluster, new_n - 1)?;
        let next = self.fat_get(tail)?;
        // Entry first: a crash then only loses clusters, never shares them.
        self.update_entry(e, e.cluster, len as u32)?;
        self.invalidate_info()?;
        self.fat_set(tail, 0x0FFF_FFFF)?;
        if self.valid(next) {
            self.free_chain(next);
        }
        Ok(())
    }
}
