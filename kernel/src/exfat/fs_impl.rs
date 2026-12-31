//! The `FileSystem` trait implementation.

use super::*;
use crate::fs::Space;

impl FileSystem for ExFat {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "exFAT"
    }

    fn space(&mut self) -> Option<Space> {
        // the free clusters are counted for writable mounts only
        let block = self.cluster_sectors as u64 * 512;
        self.writable.then_some(Space { block, total: self.clusters as u64, free: self.free.min(self.clusters) as u64 })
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
        // room for the zeros behind the valid data too
        let room = (s.length as usize).div_ceil(512) * 512;
        let mut data = crate::mem::file_buffer(room)?;
        data.truncate(valid.div_ceil(512) * 512);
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
        let mut file = self.recall(path)?;
        let result = self.read_range(&mut file, offset, out);
        self.last = Some(file);
        result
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

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.writable_check()?;
        let result = self.rename_entry(from, to);
        self.finish(result).map(|()| true)
    }

    fn renames(&self) -> bool {
        self.writable
    }

    fn sync(&mut self) -> Result<()> {
        // Every operation leaves the volume clean by itself.
        if self.writable { self.volume.flush() } else { Ok(()) }
    }
}
