//! Inodes, directories, path resolution and file data.

use super::*;
use crate::fs::Walk;

impl DerpFs {
    // ------------------------------------------------------------ objects

    /// (kind, size)
    pub(super) fn read_inode(&mut self, oid: u64) -> Result<(u16, u64)> {
        let item = self.tree_get(mkkey(oid, I_INODE, 0))?.filter(|i| i.len == INODE_SIZE);
        let item = item.ok_or("damaged DerpFS volume (missing inode)")?;
        let (kind, size) = (rd16(&item.value, 0) as u16, rd64(&item.value, 8));
        if kind != KIND_FILE && kind != KIND_DIR {
            return Err("damaged DerpFS volume (bad inode)");
        }
        Ok((kind, size))
    }

    pub(super) fn put_inode(&mut self, oid: u64, kind: u16, size: u64, parent: u64) -> Result<()> {
        let v = inode_value(kind, size, parent, self.txn);
        self.tree_delete(mkkey(oid, I_INODE, 0))?;
        self.tree_insert(mkkey(oid, I_INODE, 0), &v)
    }

    pub(super) fn dir_lookup(&mut self, dir: u64, name: &[u8]) -> Result<Lookup> {
        let hash = name_hash(name);
        let mut k = mkkey(dir, I_DIRENT, hash);
        let first = k.1; // probe slots are first .. first + 7
        let mut taken = 0u32;
        for _ in 0..8 {
            let Some(item) = self.tree_next(k)? else { break };
            if item.key.0 != dir || item.key.1 >= first + 8 {
                break;
            }
            taken |= 1 << (item.key.1 - first);
            if item.dirent_name()? == name {
                let found = Found { child: rd64(&item.value, 0), kind: item.value[8] as u16, at: item.key.1 };
                return Ok(Lookup::Present(found));
            }
            k.1 = item.key.1 + 1;
        }
        Ok(Lookup::Missing((0..8).find(|i| taken & 1 << i == 0).map(|i| hash + i)))
    }

    pub(super) fn resolve(&mut self, path: &str) -> Result<Object> {
        let (kind, size) = self.read_inode(ROOT_OID)?;
        if kind != KIND_DIR {
            return Err("damaged DerpFS volume (root is not a directory)");
        }
        let mut o = Object { oid: ROOT_OID, size, kind };
        let mut walk = Walk::new(ROOT_OID);
        for (depth, name) in path.split('/').filter(|p| !p.is_empty()).enumerate() {
            if o.kind != KIND_DIR {
                return Err("not a directory");
            }
            if name.len() > 255 || depth > 128 {
                return Err("not found");
            }
            let Lookup::Present(entry) = self.dir_lookup(o.oid, name.as_bytes())? else { return Err("not found") };
            let (kind, size) = self.read_inode(entry.child)?;
            if kind != entry.kind {
                return Err("damaged DerpFS volume (entry kind mismatch)");
            }
            walk.enter(entry.child)?;
            o = Object { oid: entry.child, size, kind };
        }
        Ok(o)
    }

    /// Resolves the parent directory of path; also returns the last component.
    pub(super) fn resolve_parent<'a>(&mut self, path: &'a str) -> Result<(Object, &'a str)> {
        let (parent, leaf) = path.rsplit_once('/').ok_or("invalid path")?;
        if path.len() >= 256 || leaf.is_empty() {
            return Err("invalid path");
        }
        let dir = self.resolve(parent)?;
        if dir.kind != KIND_DIR {
            return Err("not a directory");
        }
        if !valid_name(leaf) {
            return Err("invalid name (UTF-8, 1-255 bytes, no control characters)");
        }
        Ok((dir, leaf))
    }

    /// Deletes the inline data and extents of oid; extents are freed at commit.
    pub(super) fn free_data(&mut self, oid: u64) -> Result<()> {
        for _ in 0..1u32 << 24 {
            let Some(item) = self.tree_next(mkkey(oid, I_INLINE, 0))? else { return Ok(()) };
            if item.key.0 != oid {
                return Ok(());
            }
            match item.key.1 >> 56 {
                I_EXTENT => {
                    let n = if item.len == 16 { rd32(&item.value, 8) as u64 } else { 0 };
                    if n == 0 || n > MAX_EXTENT {
                        return Err("damaged DerpFS volume (bad extent)");
                    }
                    self.pend_free(rd64(&item.value, 0), n)?;
                }
                I_INLINE => {}
                _ => return Err("damaged DerpFS volume (unknown item)"),
            }
            self.tree_delete(item.key)?;
        }
        Err("damaged DerpFS volume (too many extents)")
    }

    pub(super) fn write_data(&mut self, oid: u64, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        // a sensitive file always gets an extent: inline, its bytes would be copied with every leaf it shares
        if data.len() <= INLINE_MAX && !self.secure {
            return self.tree_insert(mkkey(oid, I_INLINE, 0), data);
        }
        let mut off = 0;
        while off < data.len() {
            let want = ((data.len() - off).div_ceil(BS) as u64).min(MAX_EXTENT);
            let (start, got) = self.alloc_blocks(want)?;
            let chunk = &data[off..data.len().min(off + got as usize * BS)];
            let (full, tail) = chunk.split_at(chunk.len() / BS * BS);
            let mut crc = !0;
            if !full.is_empty() {
                self.write_blocks(start, full)?;
                crc = crc32c::update(crc, full);
            }
            if !tail.is_empty() {
                let mut padded = [0u8; BS];
                padded[..tail.len()].copy_from_slice(tail);
                self.write_blocks(start + (full.len() / BS) as u64, &padded)?;
                crc = crc32c::update(crc, &padded);
            }
            let mut v = [0u8; 16];
            wr64(&mut v, 0, start);
            wr32(&mut v, 8, got as u32);
            wr32(&mut v, 12, !crc);
            self.tree_insert(mkkey(oid, I_EXTENT, off as u64), &v)?;
            off += got as usize * BS;
        }
        Ok(())
    }

    /// Creates a directory entry for a new object and returns its oid.
    pub(super) fn new_entry(&mut self, dir: u64, name: &str, kind: u16, free: Option<u64>) -> Result<u64> {
        let at = free.ok_or("too many names with the same hash")?;
        let oid = self.work.next_oid;
        self.work.next_oid = oid.checked_add(1).ok_or("damaged DerpFS volume (object ids)")?;
        self.put_entry(dir, name, kind, oid, Some(at))?;
        Ok(oid)
    }

    /// The directory entry `name` of the object `oid`, in the free probe slot `free`.
    pub(super) fn put_entry(&mut self, dir: u64, name: &str, kind: u16, oid: u64, free: Option<u64>) -> Result<()> {
        let at = free.ok_or("too many names with the same hash")?;
        let mut v = [0u8; 10 + 255];
        wr64(&mut v, 0, oid);
        v[8] = kind as u8;
        v[9] = name.len() as u8;
        v[10..10 + name.len()].copy_from_slice(name.as_bytes());
        self.tree_insert(mkkey(dir, I_DIRENT, at), &v[..10 + name.len()])
    }

    pub(super) fn do_write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.secure |= scrub::sensitive(path);
        let (dir, leaf) = self.resolve_parent(path)?;
        let oid = match self.dir_lookup(dir.oid, leaf.as_bytes())? {
            Lookup::Present(entry) => {
                // overwrite: the old data is released at commit
                if entry.kind == KIND_DIR {
                    return Err("is a directory");
                }
                self.free_data(entry.child)?;
                entry.child
            }
            Lookup::Missing(free) => self.new_entry(dir.oid, leaf, KIND_FILE, free)?,
        };
        self.write_data(oid, data)?;
        self.put_inode(oid, KIND_FILE, data.len() as u64, dir.oid)
    }

    pub(super) fn do_mkdir(&mut self, path: &str) -> Result<()> {
        let (dir, leaf) = self.resolve_parent(path)?;
        let Lookup::Missing(free) = self.dir_lookup(dir.oid, leaf.as_bytes())? else {
            return Err("already exists");
        };
        let oid = self.new_entry(dir.oid, leaf, KIND_DIR, free)?;
        self.put_inode(oid, KIND_DIR, 0, dir.oid)
    }

    pub(super) fn do_remove(&mut self, path: &str) -> Result<()> {
        const MISSING: &str = "damaged DerpFS volume (missing item)";
        self.secure |= scrub::sensitive(path);
        if path == "/" {
            return Err("cannot remove the root directory");
        }
        let (dir, leaf) = self.resolve_parent(path)?;
        let Lookup::Present(entry) = self.dir_lookup(dir.oid, leaf.as_bytes())? else { return Err("not found") };
        let oid = entry.child;
        if entry.kind == KIND_DIR {
            let first = self.tree_next(mkkey(oid, I_DIRENT, 0))?;
            if first.is_some_and(|i| i.key.0 == oid && i.key.1 >> 56 == I_DIRENT) {
                return Err("directory not empty");
            }
        }
        if !self.tree_delete((dir.oid, entry.at))? {
            return Err(MISSING);
        }
        self.free_data(oid)?;
        if !self.tree_delete(mkkey(oid, I_INODE, 0))? {
            return Err(MISSING);
        }
        Ok(())
    }
}
