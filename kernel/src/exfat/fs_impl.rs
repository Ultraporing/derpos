//! The `FileSystem` trait implementation.

use super::*;

impl FileSystem for ExFat {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "exFAT"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let dir = self.directory(path)?;
        Ok(Self::entries(&dir)
            .into_iter()
            .map(|e| {
                let directory = e.attributes & DIRECTORY != 0;
                DirEntry {
                    name: String::from_utf16_lossy(&e.name),
                    kind: if directory { Kind::Directory } else { Kind::File },
                    size: if directory { 0 } else { e.stream.length },
                }
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        if path.split('/').all(str::is_empty) {
            return Err("is a directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & DIRECTORY != 0 {
            return Err("is a directory");
        }
        let s = e.stream;
        if s.length > max_file() {
            return Err("file too large");
        }
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        // Everything past the valid data length reads as zero.
        let valid = s.valid as usize;
        let mut data = alloc::vec![0u8; valid.div_ceil(512) * 512];
        if valid != 0 {
            let clusters = self.extent(s.first, s.valid.div_ceil(self.cluster_bytes() as u64), s.contiguous)?;
            self.read_clusters(&clusters, &mut data)?;
        }
        data.truncate(valid);
        data.resize(s.length as usize, 0);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        let result = match self.find(&dir, leaf) {
            Some(e) => self.replace(dir, e, data),
            None => self.create(dir, leaf, ARCHIVE, data),
        };
        self.finish(result)
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        if path.split('/').all(str::is_empty) {
            return Ok(DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 });
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        let directory = e.attributes & DIRECTORY != 0;
        Ok(DirEntry {
            name: String::from_utf16_lossy(&e.name),
            kind: if directory { Kind::Directory } else { Kind::File },
            size: if directory { 0 } else { e.stream.length },
        })
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let (_, e) = self.locate(path)?;
        let s = e.stream;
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
        let mut c = self.nth(&s, offset / cb as u64)?;
        let (mut a, mut done) = ((offset % cb as u64) as usize, 0);
        while done < disk {
            // Clusters that follow each other are read in one go.
            let (mut last, mut avail, mut next) = (c, cb - a, 0);
            while done + avail < disk {
                next = self.step(last, s.contiguous)?;
                if next != last + 1 {
                    break;
                }
                (last, avail) = (next, avail + cb);
            }
            let len = avail.min(disk - done);
            self.read_seg(c, a, &mut out[done..done + len])?;
            done += len;
            (c, a) = (next, 0);
        }
        Ok(n)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, e) = self.locate(path)?;
        if e.attributes & READ_ONLY != 0 {
            return Err("is a directory or write protected");
        }
        let result = self.write_core(&dir, &e, offset, data);
        self.finish(result)
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.writable_check()?;
        let (dir, e) = self.locate(path)?;
        if e.attributes & READ_ONLY != 0 {
            return Err("is a directory or write protected");
        }
        let result = match len.cmp(&e.stream.length) {
            core::cmp::Ordering::Equal => return Ok(()),
            core::cmp::Ordering::Greater => self.write_core(&dir, &e, len, &[]),
            core::cmp::Ordering::Less => self.shrink(&dir, &e, len),
        };
        self.finish(result)
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        if self.find(&dir, leaf).is_some() {
            return Err("already exists");
        }
        // A new directory is one zeroed cluster.
        let zero = alloc::vec![0u8; self.cluster_bytes()];
        let result = self.create(dir, leaf, DIRECTORY, &zero);
        self.finish(result)
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let result = self.delete(path);
        self.finish(result)
    }

    fn sync(&mut self) -> Result<()> {
        // Every operation leaves the volume clean by itself.
        if self.writable { self.volume.flush() } else { Ok(()) }
    }
}
