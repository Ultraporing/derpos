//! The `FileSystem` interface of XFS: listing and reading; the changes are in `fs_write.rs`.

use super::{BAD, Inode, TYPE_DIR, TYPE_FILE, TYPE_LINK, TYPE_MASK, Xfs};
use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind, Space};
use alloc::string::String;
use alloc::vec::Vec;

impl Xfs {
    /// What `list` and `stat` report for an inode; a symbolic link carries its target.
    fn kind(&self, inode: &Inode) -> Kind {
        match inode.mode & TYPE_MASK {
            TYPE_DIR => Kind::Directory,
            TYPE_LINK => Kind::Symlink(self.link_target(inode)),
            _ => Kind::File,
        }
    }
}

impl FileSystem for Xfs {
    fn case_sensitive(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "XFS"
    }

    fn space(&mut self) -> Option<Space> {
        let mut sb = [0u8; 512];
        self.volume.read(0, &mut sb).ok()?;
        let be = |at: usize| u64::from_be_bytes(sb[at..at + 8].try_into().unwrap());
        let total = be(0x08);
        Some(Space { block: self.block_size, total, free: be(0x90).min(total) })
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if directory.mode & TYPE_MASK != TYPE_DIR {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, number) in self.entries(&directory)? {
            let inode = self.inode(number)?;
            crate::fs::push_entry(&mut out, DirEntry { name, kind: self.kind(&inode), size: inode.size })?;
        }
        Ok(out)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.replace_file(path, data)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.write_piece(path, offset, data)
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.resize(path, len)
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.make_folder(path)
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.remove_name(path)
    }

    fn renames(&self) -> bool {
        true
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.move_name(from, to).map(|()| true)
    }

    fn ranges(&self) -> bool {
        true
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let inode = self.lookup(path)?;
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        Ok(DirEntry { name: String::from(name), kind: self.kind(&inode), size: inode.size })
    }

    /// Reads only the blocks of the extents that overlap the range; holes and unwritten extents read as zeros.
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        // a failed lookup keeps the old entry: a read through a link fails before it is followed
        let writes = self.volume.writes();
        if self.last.as_ref().is_none_or(|last| last.0 != path || last.2 != writes) {
            let inode = self.lookup(path)?;
            if inode.mode & TYPE_MASK != TYPE_FILE {
                return self.read_inode(&inode, offset, out); // the error for it; only files are remembered
            }
            self.last = Some((String::from(path), inode, writes));
        }
        let Some((_, inode, _)) = &self.last else { return Err("not found") };
        self.read_inode(inode, offset, out)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let inode = self.lookup(path)?;
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {
                if inode.size > crate::mem::file_limit() {
                    return Err("file too large to read whole");
                }
                self.content(&inode, crate::mem::file_limit(), u64::MAX)
            }
            TYPE_DIR => Err("is a directory"),
            TYPE_LINK => Err("is a symbolic link (not followed yet)"),
            _ => Err("not a regular file"),
        }
    }
}

impl Xfs {
    fn read_inode(&self, inode: &Inode, offset: u64, out: &mut [u8]) -> Result<usize> {
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            TYPE_LINK => return Err("is a symbolic link (not followed yet)"),
            _ => return Err("not a regular file"),
        }
        let n = (out.len() as u64).min(inode.size.saturating_sub(offset)) as usize;
        if n == 0 {
            return Ok(0);
        }
        let out = &mut out[..n];
        if inode.format == 1 {
            let data = inode.fork.get(..(inode.size as usize).min(inode.fork.len())).ok_or(BAD)?;
            out.fill(0);
            let start = (offset as usize).min(data.len());
            let m = n.min(data.len() - start);
            out[..m].copy_from_slice(&data[start..start + m]);
            return Ok(n);
        }
        out.fill(0);
        let end = offset + n as u64;
        for e in self.extent_list(inode)? {
            let bytes = |block: u64| block.checked_mul(self.block_size).ok_or(BAD);
            let (from, to) = (bytes(e.start)?, bytes(e.start.checked_add(e.count).ok_or(BAD)?)?);
            if e.unwritten || to <= offset || from >= end {
                continue;
            }
            let (s, t) = (from.max(offset), to.min(end));
            // an extent does not cross an allocation group
            let physical = self.block_offset(e.block)? + (s - from);
            self.read_raw(physical, &mut out[(s - offset) as usize..(t - offset) as usize])?;
        }
        Ok(n)
    }
}
