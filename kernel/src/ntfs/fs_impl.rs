//! The `FileSystem` trait implementation.

use super::*;

impl Ntfs {
    /// The content of the file at `path`, if it is one that can be read.
    fn data_of(&self, path: &str) -> Result<Attr> {
        let (number, record) = self.lookup(path)?;
        if le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Err("is a directory");
        }
        self.check_special(number, &record)?;
        let data = self.attr(number, AT_DATA, "")?.ok_or("file has no data stream")?;
        if data.flags & COMPRESSED_OR_ENCRYPTED != 0
            || (!data.resident && data.compression_unit != 0 && data.flags & SPARSE_FLAG == 0)
        {
            return Err(COMPRESSED);
        }
        Ok(data)
    }
}

impl FileSystem for Ntfs {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "NTFS"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let (number, record) = self.lookup(path)?;
        if le(&record, 0x16, 2)? & REC_IS_DIR == 0 {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, reference, cached) in self.entries(number)? {
            if name == "." || (number == REC_ROOT && name.starts_with('$')) {
                continue;
            }
            let directory =
                self.entry_record(reference).and_then(|r| le(&r, 0x16, 2)).is_ok_and(|f| f & REC_IS_DIR != 0);
            let (kind, size) = if directory {
                (Kind::Directory, 0)
            } else {
                let data = self.attr(reference & REF_MASK, AT_DATA, "").ok().flatten();
                (Kind::File, data.map_or(cached, |d| d.size))
            };
            out.push(DirEntry { name, kind, size });
        }
        Ok(out)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.last = None;
        const ONLY: &str = "NTFS: only an existing file can be overwritten";
        if !self.writable {
            return Err("read-only filesystem");
        }
        let (number, record) = match self.lookup(path) {
            Err("not found") => return self.create(path, data, false),
            other => other?,
        };
        // the first 24 records belong to NTFS itself
        if number < 24 || le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Err(ONLY);
        }
        self.check_special(number, &record)?;
        let a = self.attr(number, AT_DATA, "")?.ok_or("file has no data stream")?;
        if a.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0 || a.compression_unit != 0 {
            return Err(COMPRESSED);
        }
        if a.resident {
            return Err("NTFS: very small files (stored in the MFT) cannot be written yet");
        }
        if a.init != a.size {
            return Err("NTFS: partly initialized files cannot be written yet");
        }
        let size = data.len() as u64;
        // everything is checked and prepared before the first write
        let allocated = a.end_vcn.saturating_mul(self.cluster);
        let mut plan = if size > allocated {
            self.grow(&a, size)?
        } else {
            Plan { runs: a.runs.clone(), alloc: allocated, mapping: None, bitmap: None }
        };
        let changed = size != a.size || plan.mapping.is_some();
        let updates = if changed { self.resize(number, &record, size, &mut plan)? } else { Vec::new() };
        // new clusters are filled up with zeros
        let mut padded = data.to_vec();
        if size > allocated {
            padded.resize(plan.alloc as usize, 0);
        }
        self.write_runs(&plan.runs, 0, &padded)?;
        self.volume.flush()?;
        for update in updates {
            self.write_runs(&update.runs, update.offset, &update.data)?;
        }
        self.volume.flush()
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.last = None;
        if !self.writable {
            return Err("read-only filesystem");
        }
        match self.lookup(path) {
            Err("not found") => self.create(path, &[], true),
            Ok(_) => Err("file exists"),
            Err(e) => Err(e),
        }
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.last = None;
        self.delete(path)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.last = None;
        self.rename_file(from, to).map(|()| true)
    }

    fn sync(&mut self) -> Result<()> {
        self.volume.flush()
    }

    fn ranges(&self) -> bool {
        true
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let (number, record) = self.lookup(path)?;
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        if le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Ok(DirEntry { name: String::from(name), kind: Kind::Directory, size: 0 });
        }
        let size = self.attr(number, AT_DATA, "")?.map_or(0, |d| d.size);
        Ok(DirEntry { name: String::from(name), kind: Kind::File, size })
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        // a file read in pieces is looked up once, not once per piece
        let writes = self.volume.writes();
        let (path, data, writes) = match self.last.take() {
            Some(last) if last.0 == path && last.2 == writes => last,
            _ => (String::from(path), self.data_of(path)?, writes),
        };
        let n = (out.len() as u64).min(data.size.saturating_sub(offset)) as usize;
        let read = if n > 0 { self.read_attr(&data, offset, &mut out[..n]) } else { Ok(()) };
        self.last = Some((path, data, writes));
        read.map(|()| n)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.last = None;
        self.modify(path, offset, data, None)
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.last = None;
        self.modify(path, 0, &[], Some(len))
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let data = self.data_of(path)?;
        if data.size > max_file() {
            return Err("file too large");
        }
        let mut out = alloc::vec![0; data.size as usize];
        self.read_attr(&data, 0, &mut out)?;
        Ok(out)
    }
}
