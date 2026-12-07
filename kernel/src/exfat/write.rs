//! Creating, replacing, growing, shrinking and deleting files.

use super::*;

impl ExFat {
    /// Creates a new file or directory in `dir`, which must not have `name`.
    pub(super) fn create(&mut self, mut dir: Dir, name: &str, attributes: u16, data: &[u8]) -> Result<()> {
        let name = self.new_name(name)?;
        let mut set = self.new_set(&name, attributes);
        let space = self.find_space(&dir, set.len() / 32)?;
        let need = data.len().div_ceil(self.cluster_bytes());
        if need as u64 + space.grow as u64 > self.free as u64 {
            return Err("disk full");
        }
        self.begin()?;
        if space.grow != 0 {
            self.grow_dir(&mut dir, space.grow)?;
        }
        let (clusters, contiguous) = self.pick(need)?;
        self.store(&clusters, contiguous, data)?;
        Self::set_stream(&mut set, clusters.first().copied().unwrap_or(0), data.len() as u64, contiguous);
        // Data and allocation reach the disk before the entry naming them.
        self.volume.flush()?;
        self.put_entries(&dir.clusters, space.slot, &set)
    }

    pub(super) fn replace(&mut self, dir: Dir, e: Entry, data: &[u8]) -> Result<()> {
        if e.attributes & (DIRECTORY | READ_ONLY) != 0 {
            return Err("is a directory or write protected");
        }
        let old = self.owned(&e.stream)?;
        let (clusters, contiguous) = self.pick(data.len().div_ceil(self.cluster_bytes()))?;
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        self.begin()?;
        // New data first, then the entry, then release the old clusters.
        self.store(&clusters, contiguous, data)?;
        wr16(&mut set, 4, e.attributes | ARCHIVE);
        wr32(&mut set, 12, crate::clock::dos_stamp());
        set[21] = 0;
        set[23] = 0;
        Self::set_stream(&mut set, clusters.first().copied().unwrap_or(0), data.len() as u64, contiguous);
        self.volume.flush()?;
        self.put_entries(&dir.clusters, e.slot, &set)?;
        self.volume.flush()?;
        self.mark(&old, false)
    }

    // ---- positional access ----

    /// Stores the new length (and the valid length, at most `valid`) of an entry set after a change.
    pub(super) fn commit_set(
        &mut self,
        dir: &Dir,
        e: &Entry,
        first: u32,
        length: u64,
        valid: u64,
        contiguous: bool,
    ) -> Result<()> {
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        wr16(&mut set, 4, e.attributes | ARCHIVE);
        wr32(&mut set, 12, crate::clock::dos_stamp());
        set[21] = 0;
        set[23] = 0;
        Self::set_stream(&mut set, first, length, contiguous);
        if valid != length {
            wr64(&mut set, 32 + 8, valid);
            let sum = set_checksum(&set);
            wr16(&mut set, 2, sum);
        }
        self.volume.flush()?;
        self.put_entries(&dir.clusters, e.slot, &set)
    }

    /// Writes `data` at `offset`, growing the file if needed; the gap is filled with zeros. A change that
    /// touches only existing data leaves the entry (and the dirty flag) alone.
    pub(super) fn write_core(&mut self, dir: &Dir, e: &Entry, offset: u64, data: &[u8]) -> Result<()> {
        let s = e.stream;
        let cb = self.cluster_bytes() as u64;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        let end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
        let new_len = end.max(s.length);
        let (old_n, new_n) = (s.length.div_ceil(cb), new_len.div_ceil(cb));
        if new_n > self.clusters as u64 {
            return Err("disk full");
        }
        let in_place = new_len == s.length && s.valid == s.length;
        // Bytes from the valid length on read as zero, so they have to be zeros before they count as valid.
        let from = offset.min(s.valid);
        let to = if s.valid < s.length { new_len } else { end };
        if from >= to && in_place {
            return Ok(());
        }
        let grow = (new_n - old_n) as usize;
        let (mut new, mut contiguous, mut last) = (Vec::new(), s.contiguous, 0);
        if grow > 0 {
            if old_n == 0 {
                (new, contiguous) = self.pick(grow)?;
            } else {
                last = self.nth(&s, old_n - 1)?;
                let behind: Vec<u32> = (last.saturating_add(1)..last.saturating_add(1 + grow as u32))
                    .take_while(|&c| self.valid(c) && !self.used(c))
                    .collect();
                if behind.len() == grow {
                    new = behind;
                } else {
                    new = self.pick(grow)?.0;
                    contiguous = false;
                }
            }
        }
        if !in_place {
            self.begin()?;
        }
        if from < to {
            let (mut idx, mut pos) = (from / cb, from);
            let mut c = if idx < old_n { self.nth(&s, idx)? } else { new[(idx - old_n) as usize] };
            loop {
                let start = idx * cb;
                let l = (to - pos).min(start + cb - pos);
                self.write_seg(c, (pos - start) as usize, l as usize, pos, offset, data, idx < old_n)?;
                pos += l;
                if pos >= to {
                    break;
                }
                idx += 1;
                c = if idx < old_n { self.step(c, s.contiguous)? } else { new[(idx - old_n) as usize] };
            }
        }
        if in_place {
            return Ok(());
        }
        if grow > 0 {
            if !contiguous {
                let mut links = Vec::new();
                if old_n > 0 {
                    if s.contiguous {
                        links.extend(s.first..s.first + old_n as u32);
                    } else {
                        links.push(last);
                    }
                }
                links.extend_from_slice(&new);
                self.fat_link(&links)?;
            }
            self.mark(&new, true)?;
        }
        let first = if old_n == 0 { new.first().copied().unwrap_or(0) } else { s.first };
        self.commit_set(dir, e, first, new_len, new_len, contiguous)
    }

    /// Cuts the file to `len` bytes (less than its length) and frees the clusters behind.
    pub(super) fn shrink(&mut self, dir: &Dir, e: &Entry, len: u64) -> Result<()> {
        let s = e.stream;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        let old = self.owned(&s)?;
        let keep = len.div_ceil(self.cluster_bytes() as u64) as usize;
        self.begin()?;
        self.commit_set(dir, e, if keep == 0 { 0 } else { s.first }, len, s.valid.min(len), s.contiguous)?;
        self.volume.flush()?;
        if keep > 0 && !s.contiguous {
            self.fat_link(&old[keep - 1..keep])?;
        }
        self.mark(&old[keep..], false)
    }

    pub(super) fn delete(&mut self, path: &str) -> Result<()> {
        if path.split('/').all(str::is_empty) {
            return Err("cannot remove the root directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & READ_ONLY != 0 {
            return Err("write protected");
        }
        if e.vendor_allocation {
            return Err("has vendor data: not removed");
        }
        if e.attributes & DIRECTORY != 0 {
            let inside = self.open_dir(&dir, &e)?;
            if inside.data.chunks_exact(32).take_while(|i| i[0] != 0).any(|i| i[0] & 0x80 != 0) {
                return Err("directory not empty");
            }
        }
        let old = self.owned(&e.stream)?;
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        for entry in set.chunks_exact_mut(32) {
            entry[0] &= 0x7F;
        }
        self.begin()?;
        self.put_entries(&dir.clusters, e.slot, &set)?;
        self.volume.flush()?;
        self.mark(&old, false)
    }
}
