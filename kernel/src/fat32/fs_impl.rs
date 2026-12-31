//! The `FileSystem` trait implementation.

use super::*;
use crate::fs::Space;

impl FileSystem for Fat32 {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "FAT32"
    }

    fn space(&mut self) -> Option<Space> {
        let free = self.free_count()?;
        Some(Space { block: self.spc as u64 * 512, total: self.clusters as u64, free: free as u64 })
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY == 0 {
            return Err("not a directory");
        }
        let dir = if e.cluster == 0 { self.root } else { e.cluster };
        Ok(self
            .entries(dir)?
            .into_iter()
            .map(|e| DirEntry {
                kind: if e.attr & DIRECTORY != 0 { Kind::Directory } else { Kind::File },
                size: e.size as u64,
                name: e.name,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY != 0 {
            return Err("is a directory");
        }
        if e.size as u64 > max_file() {
            return Err("file too large");
        }
        let bytes = self.spc as usize * 512;
        let count = (e.size as usize).div_ceil(bytes);
        let chain = self.chain(e.cluster, count)?;
        if chain.len() != count {
            return Err("damaged cluster chain");
        }
        let mut data = crate::mem::file_buffer(count * bytes)?;
        // one request per run of clusters that follow each other, all of them as one batch
        let mut requests = Vec::new();
        let (mut rest, mut i) = (&mut data[..], 0);
        while i < chain.len() {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1].wrapping_add(1) {
                j += 1;
            }
            let (run, tail) = core::mem::take(&mut rest).split_at_mut((j - i) * bytes);
            requests.push(crate::block::Request::new(self.cluster_sector(chain[i]), run));
            (rest, i) = (tail, j);
        }
        self.volume.read_many(&mut requests);
        crate::block::first_error(&requests)?;
        drop(requests);
        data.truncate(e.size as usize);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        let size = u32::try_from(data.len()).map_err(|_| "file too large")?;
        let existing = self.find(dir, leaf)?;
        if existing.as_ref().is_some_and(|e| e.attr & (DIRECTORY | READ_ONLY) != 0) {
            return Err("is a directory or write protected");
        }
        if existing.is_none() && plain_short(leaf).is_none() {
            check_long_name(leaf)?;
        }
        let cluster = self.write_chain(data)?;
        match existing {
            // New data first, then the entry, then release the old chain.
            Some(e) => {
                let mut raw = self.dir_get(dir, e.index)?;
                wr16(&mut raw, 20, cluster >> 16);
                wr16(&mut raw, 26, cluster);
                wr32(&mut raw, 28, size);
                raw[11] |= ARCHIVE;
                let stamp = crate::clock::dos_stamp();
                wr16(&mut raw, 22, stamp & 0xFFFF);
                for at in [18, 24] {
                    wr16(&mut raw, at, stamp >> 16);
                }
                self.dir_put(dir, e.index, &raw)?;
                self.invalidate_info()?;
                self.free_chain(e.cluster);
            }
            None => {
                if let Err(e) = self.add_entry(dir, leaf, ARCHIVE, cluster, size) {
                    self.free_chain(cluster);
                    return Err(e);
                }
            }
        }
        self.volume.flush()
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let e = self.resolve(path)?;
        Ok(DirEntry {
            kind: if e.attr & DIRECTORY != 0 { Kind::Directory } else { Kind::File },
            size: e.size as u64,
            name: if e.dir == 0 { String::from("/") } else { e.name },
        })
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY != 0 {
            return Err("is a directory");
        }
        let size = e.size as u64;
        if offset >= size || out.is_empty() {
            return Ok(0);
        }
        let n = out.len().min((size - offset) as usize);
        let cb = self.cluster_bytes();
        let mut c = self.walk(e.cluster, offset / cb)?;
        let (mut a, mut done) = ((offset % cb) as usize, 0);
        // Clusters that follow each other are read in one go, the whole sectors of all runs as one batch.
        let mut requests = Vec::new();
        let mut rest = &mut out[..n];
        let mut held = (u64::MAX, [0u8; 512]);
        while done < n {
            let (mut last, mut avail, mut next) = (c, cb as usize - a, 0);
            while done + avail < n {
                next = self.link(&mut held, last)?;
                if !self.valid(next) {
                    return Err("damaged cluster chain");
                }
                if next != last + 1 {
                    break;
                }
                (last, avail) = (next, avail + cb as usize);
            }
            let len = avail.min(n - done);
            let (piece, tail) = core::mem::take(&mut rest).split_at_mut(len);
            if a % 512 == 0 && len % 512 == 0 {
                requests.push(crate::block::Request::new(self.cluster_sector(c) + (a / 512) as u64, piece));
            } else {
                self.read_seg(c, a, piece)?;
            }
            rest = tail;
            done += len;
            (c, a) = (next, 0);
        }
        self.volume.read_many(&mut requests);
        crate::block::first_error(&requests)?;
        Ok(n)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let e = self.file_entry(path)?;
        self.write_core(&e, offset, data)?;
        self.volume.flush()
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.writable_check()?;
        let e = self.file_entry(path)?;
        if len > u32::MAX as u64 {
            return Err("file too large");
        }
        match len.cmp(&(e.size as u64)) {
            core::cmp::Ordering::Equal => return Ok(()),
            core::cmp::Ordering::Greater => self.write_core(&e, len, &[])?,
            core::cmp::Ordering::Less => self.shrink(&e, len)?,
        }
        self.volume.flush()
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.rename_entry(from, to)
    }

    fn renames(&self) -> bool {
        true
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        if self.find(dir, leaf)?.is_some() {
            return Err("already exists");
        }
        if plain_short(leaf).is_none() {
            check_long_name(leaf)?;
        }
        let c = self.allocate(None)?;
        let up = if dir == self.root { 0 } else { dir };
        let result = (|| {
            self.zero(c)?;
            self.dir_put(c, 0, &make_entry(b".          ", 0, DIRECTORY, c, 0))?;
            self.dir_put(c, 1, &make_entry(b"..         ", 0, DIRECTORY, up, 0))?;
            self.add_entry(dir, leaf, DIRECTORY, c, 0)
        })();
        if result.is_err() {
            self.free_chain(c);
        }
        result.and_then(|()| self.volume.flush())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let e = self.resolve(path)?;
        if e.dir == 0 {
            return Err("cannot remove the root directory");
        }
        if e.attr & READ_ONLY != 0 {
            return Err("write protected");
        }
        if e.attr & DIRECTORY != 0 && self.entries(e.cluster)?.iter().any(|i| i.name != "." && i.name != "..") {
            return Err("directory not empty");
        }
        for i in e.first_index..=e.index {
            let mut raw = self.dir_get(e.dir, i)?;
            raw[0] = 0xE5;
            self.dir_put(e.dir, i, &raw)?;
        }
        self.invalidate_info()?;
        self.free_chain(e.cluster);
        self.volume.flush()
    }
}

impl Fat32 {
    /// Free clusters: the number the FSInfo sector keeps, else counted in the table of a volume that is not too big.
    fn free_count(&self) -> Option<u32> {
        const COUNTED: u32 = 4 << 20;
        let mut sector = [0u8; 512];
        if self.info_sector != 0 && self.volume.read(self.info_sector, &mut sector).is_ok() {
            let free = u32::from_le_bytes(sector[488..492].try_into().unwrap());
            if sector[484..488] == *b"rrAa" && free <= self.clusters {
                return Some(free);
            }
        }
        if self.clusters > COUNTED {
            return None;
        }
        let mut table = alloc::vec![0u8; 64 << 10];
        let (mut free, mut cluster) = (0, 0u32);
        let sectors = (self.clusters as u64 + 2).div_ceil(128).min(self.fat_sectors);
        let mut at = 0;
        while at < sectors {
            let n = (sectors - at).min(128) as usize;
            self.volume.read(self.fat_start + at, &mut table[..n * 512]).ok()?;
            for entry in table[..n * 512].chunks_exact(4) {
                if cluster >= 2 && cluster < self.clusters + 2 {
                    free += (u32::from_le_bytes(entry.try_into().unwrap()) & 0x0FFF_FFFF == 0) as u32;
                }
                cluster += 1;
            }
            at += n as u64;
        }
        Some(free)
    }
}
