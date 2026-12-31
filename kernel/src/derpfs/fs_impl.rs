//! The `FileSystem` trait implementation.

use super::*;

impl FileSystem for DerpFs {
    fn case_sensitive(&self) -> bool {
        true
    }

    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "DerpFS"
    }

    fn space(&mut self) -> Option<Space> {
        let free = self.total.saturating_sub(self.work.used);
        Some(Space { block: BS as u64, total: self.total, free })
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let dir = self.resolve(path)?;
        if dir.kind != KIND_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        let mut k = mkkey(dir.oid, I_DIRENT, 0);
        for _ in 0..1u32 << 24 {
            let Some(item) = self.tree_next(k)? else { return Ok(out) };
            if item.key.0 != dir.oid || item.key.1 >> 56 != I_DIRENT {
                return Ok(out);
            }
            let name = String::from_utf8_lossy(item.dirent_name()?).into_owned();
            let (kind, size) = self.read_inode(rd64(&item.value, 0))?;
            let kind = if kind == KIND_DIR { Kind::Directory } else { Kind::File };
            out.try_reserve(1).map_err(|_| NO_MEMORY)?;
            out.push(DirEntry { name, kind, size });
            k.1 = item.key.1 + 1; // the type byte is I_DIRENT: cannot overflow
        }
        Err("damaged DerpFS volume (directory loop)")
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        const DAMAGED: &str = "damaged DerpFS volume (bad file data)";
        let o = self.resolve(path)?;
        if o.kind != KIND_FILE {
            return Err("is a directory");
        }
        if o.size > max_file() {
            return Err("file too large");
        }
        let size = o.size as usize;
        let alloc = size.div_ceil(BS) * BS;
        let mut data = crate::mem::file_buffer(alloc)?;
        let mut done = 0;
        let mut k = mkkey(o.oid, I_INLINE, 0);
        for _ in 0..1u32 << 20 {
            let Some(item) = self.tree_next(k)? else { break };
            if item.key.0 != o.oid {
                break;
            }
            let off = item.key.1 & OFF_MASK;
            match item.key.1 >> 56 {
                I_INLINE => {
                    // size <= alloc, so an item of the file's size fits
                    if off != 0 || item.len != size {
                        return Err(DAMAGED);
                    }
                    data[..size].copy_from_slice(&item.value[..size]);
                }
                I_EXTENT => {
                    let (start, n) = (rd64(&item.value, 0), rd32(&item.value, 8) as u64);
                    if item.len != 16
                        || off % BS as u64 != 0
                        || off < done
                        || n == 0
                        || n > MAX_EXTENT
                        || off + n * BS as u64 > alloc as u64
                        || start < self.fixed
                        || start >= self.total
                        || n > self.total - start
                    {
                        return Err(DAMAGED);
                    }
                    done = off + n * BS as u64;
                    let out = &mut data[off as usize..done as usize];
                    self.read_blocks(start, out)?;
                    if crc32c(out) != rd32(&item.value, 12) {
                        return Err("data checksum mismatch");
                    }
                }
                _ => return Err(DAMAGED),
            }
            let Some(next) = item.key.1.checked_add(1) else { break };
            k.1 = next;
        }
        data.truncate(size);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.transaction(|fs| fs.do_write_file(path, data))
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.transaction(|fs| fs.do_mkdir(path))
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.transaction(|fs| fs.do_remove(path))
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.transaction(|fs| fs.do_rename(from, to)).map(|()| true)
    }

    fn renames(&self) -> bool {
        self.writable
    }

    fn scrub_free(&mut self, from: u64, max: u64) -> Result<(u64, u64)> {
        DerpFs::scrub_free(self, from, max)
    }
    // sync: nothing to do, every operation is committed and flushed on return.
}
