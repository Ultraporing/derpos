//! What can be written so far: new content for an existing small file (kept inline in its leaf). Everything else is
//! refused with the reason. A volume only becomes writable if every feature on it is one this code keeps up to date.

use super::txn::{insert, item, remove};
use super::*;

const INLINE_LIMIT: usize = 2048;
// incompat: backrefs, default subvolume, LZO, zstd, big metadata, extended irefs, skinny metadata, no holes
const INCOMPAT_OK: u64 = 0x1 | 0x2 | 0x8 | 0x10 | 0x20 | 0x40 | 0x100 | 0x200;
// compat_ro: free space tree and its valid bit, block group tree
const COMPAT_RO_OK: u64 = 0x1 | 0x2 | 0x8;
const QUOTA_TREE: u64 = 8;

impl Btrfs {
    /// Why this volume must not be written, if there is a reason.
    pub(super) fn check_writable(&mut self) -> Result<()> {
        let superblock = &self.txn.superblock;
        let (incompat, compat_ro) = (le64(superblock, 0xBC)?, le64(superblock, 0xB4)?);
        if cfg!(feature = "readonly") {
            return Err("this test build does not write disks");
        }
        // anything but "written": a seed device, an error, an unfinished change of id, a metadata dump
        if le64(superblock, 0x38)? & !1 != 0 {
            return Err("btrfs: the volume is marked as not to be written");
        }
        if !self.checksums {
            return Err("btrfs: only crc32c volumes can be written");
        }
        if incompat & !INCOMPAT_OK != 0 || incompat & 0x100 == 0 {
            return Err("btrfs: the volume has features that cannot be written yet");
        }
        if compat_ro & !COMPAT_RO_OK != 0 || compat_ro & 3 != 3 {
            return Err("btrfs: writing needs the free space tree and no unknown features");
        }
        let quota = Key::new(QUOTA_TREE, ROOT_ITEM, 0);
        if !self.search(self.root_tree, quota, Key::new(QUOTA_TREE, ROOT_ITEM, u64::MAX))?.is_empty() {
            return Err("btrfs: volumes with quotas cannot be written yet");
        }
        Ok(())
    }

    pub(super) fn not_yet(&self, reason: &'static str) -> &'static str {
        if self.writable { reason } else { "read-only filesystem" }
    }

    pub(super) fn overwrite(&mut self, path: &str, data: &[u8]) -> Result<()> {
        if !self.writable {
            return Err("read-only filesystem");
        }
        let node = self.lookup(path).map_err(|e| match e {
            "not found" => "btrfs: creating files is not supported yet",
            other => other,
        })?;
        if self.inode(node)?.mode & 0xF000 != 0x8000 {
            return Err("not a regular file");
        }
        if data.len() > INLINE_LIMIT {
            return Err("btrfs: only files up to 2 KiB can be written yet");
        }
        let roots = Key::new(node.tree, ROOT_ITEM, 0);
        let found = self.search(self.root_tree, roots, Key::new(node.tree, ROOT_ITEM, u64::MAX))?;
        let (_, root) = found.last().ok_or(BAD)?;
        if le64(root, 200)? != 0 {
            return Err("btrfs: the subvolume has snapshots (writing there is not supported yet)");
        }
        if le64(root, 208)? & 1 != 0 {
            return Err("btrfs: the subvolume is read-only");
        }
        let tree = self.tree(node.tree)?;
        let extents = Key::new(node.ino, EXTENT_DATA, 0);
        let extents = self.search(tree, extents, Key::new(node.ino, EXTENT_DATA, u64::MAX))?;
        // an inline extent, compressed or not (byte 16), is replaced as a whole; no encryption or other encoding
        let inline = |e: &[u8]| e.len() >= 21 && e[20] == 0 && e[17..20] == [0; 3];
        match extents.as_slice() {
            [] => {}
            [(key, e)] if key.offset == 0 && inline(e) => {}
            _ => return Err("btrfs: only files stored inline can be changed yet"),
        }
        // the trees as they are, in case the transaction is given up (nothing is on the disk before `commit`)
        let before = (self.root_tree, self.trees.clone(), self.txn.superblock.clone());
        let result = self.replace_inline(node, data, !extents.is_empty()).and_then(|()| self.commit());
        if result.is_err() {
            (self.root_tree, self.trees, self.txn.superblock) = before;
            self.txn.dirty.clear();
        }
        result
    }

    fn replace_inline(&mut self, node: Node, data: &[u8], present: bool) -> Result<()> {
        self.begin()?;
        let (generation, now) = (self.txn.generation, crate::clock::unix_time());
        let key = Key::new(node.ino, INODE_ITEM, 0);
        self.modify(node.tree, key, |items| {
            let inode = item(items, key)?;
            if inode.len() < 160 || le64(inode, 64)? & 0xC0 != 0 {
                return Err("btrfs: the file is protected against changes");
            }
            let size = (data.len() as u64).to_le_bytes();
            inode[8..16].copy_from_slice(&generation.to_le_bytes());
            inode[16..24].copy_from_slice(&size);
            inode[24..32].copy_from_slice(&size); // bytes used
            let sequence = le64(inode, 72)?.wrapping_add(1);
            inode[72..80].copy_from_slice(&sequence.to_le_bytes());
            for time in [124, 136] {
                inode[time..time + 8].copy_from_slice(&now.to_le_bytes());
                inode[time + 8..time + 12].fill(0);
            }
            Ok(())
        })?;
        let key = Key::new(node.ino, EXTENT_DATA, 0);
        let mut extent = alloc::vec![0u8; 21];
        extent[0..8].copy_from_slice(&generation.to_le_bytes());
        extent[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
        extent.extend_from_slice(data);
        self.modify(node.tree, key, |items| {
            if present {
                remove(items, key)?;
            }
            if data.is_empty() { Ok(()) } else { insert(items, key, extent) }
        })
    }
}
