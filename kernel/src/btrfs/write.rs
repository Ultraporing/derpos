//! Writing: the transaction around every change, and what may be written at all. Everything else is refused with the
//! reason. A volume only becomes writable if every feature on it is one this code keeps up to date.

use super::txn::item;
use super::*;

// incompat: backrefs, default subvolume, LZO, zstd, big metadata, extended irefs, skinny metadata, no holes
const INCOMPAT_OK: u64 = 0x1 | 0x2 | 0x8 | 0x10 | 0x20 | 0x40 | 0x100 | 0x200;
// compat_ro: free space tree and its valid bit, block group tree
const COMPAT_RO_OK: u64 = 0x1 | 0x2 | 0x8;
const QUOTA_TREE: u64 = 8;
// an unfinished balance: its saved state, and the trees of a relocation under way
const BALANCE_OBJECT: u64 = -4i64 as u64;
const TEMPORARY_ITEM: u8 = 248;
const RELOC_TREE: u64 = -8i64 as u64;

/// Inode flags: no data checksums, no copy on write, immutable and append-only.
pub(super) const NODATASUM: u64 = 0x1;
const PROTECTED: u64 = 0x40 | 0x80;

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
        self.sector_size()?;
        let balance = Key::new(BALANCE_OBJECT, TEMPORARY_ITEM, 0);
        let reloc = Key::new(RELOC_TREE, ROOT_ITEM, 0);
        if !self.search(self.root_tree, balance, balance)?.is_empty()
            || !self.search(self.root_tree, reloc, Key::new(RELOC_TREE, ROOT_ITEM, u64::MAX))?.is_empty()
        {
            return Err("btrfs: a balance or relocation is unfinished: let Linux finish it first");
        }
        let quota = Key::new(QUOTA_TREE, ROOT_ITEM, 0);
        if !self.search(self.root_tree, quota, Key::new(QUOTA_TREE, ROOT_ITEM, u64::MAX))?.is_empty() {
            return Err("btrfs: volumes with quotas cannot be written yet");
        }
        Ok(())
    }

    /// One change of the volume: all of `change` or nothing. Nothing that is in use now is written over before the
    /// new superblock is on the disk.
    pub(super) fn transact<T>(&mut self, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if !self.writable {
            return Err("read-only filesystem");
        }
        // the trees as they are, in case the transaction is given up
        let before = (self.root_tree, self.chunk_tree, self.trees.clone(), self.txn.superblock.clone());
        let chunks = self.chunks.len();
        let result = self.begin().and_then(|()| change(self)).and_then(|value| self.commit().map(|()| value));
        if result.is_err() {
            (self.root_tree, self.chunk_tree, self.trees, self.txn.superblock) = before;
            self.chunks.truncate(chunks);
            self.txn.dirty.clear();
            self.txn.events.clear();
        }
        result
    }

    /// A subvolume marked read-only (most snapshots) stays as it is, and one that is being deleted too.
    pub(super) fn writable_tree(&mut self, tree: u64) -> Result<()> {
        let low = Key::new(tree, ROOT_ITEM, 0);
        let found = self.search(self.root_tree, low, Key::new(tree, ROOT_ITEM, u64::MAX))?;
        let (_, root) = found.last().ok_or(BAD)?;
        if root.len() < 247 {
            return Err("btrfs: old kind of root item");
        }
        if le64(root, 208)? & 1 != 0 {
            return Err("btrfs: the subvolume is read-only");
        }
        // no references left, or the deletion has begun
        if le32(root, 216)? == 0 || le64(root, 220)? != 0 {
            return Err("btrfs: the subvolume is being deleted");
        }
        // no snapshot is of a transaction still to come
        if le64(root, 200)? > le64(&self.txn.superblock, 0x48)? {
            return Err(BAD);
        }
        Ok(())
    }

    /// The inode item of a node, checked for its length.
    pub(super) fn inode_item(&mut self, node: Node) -> Result<Vec<u8>> {
        if node.ino == STUB_INO {
            let mut folder = alloc::vec![0u8; 160];
            folder[52..56].copy_from_slice(&0o040_755u32.to_le_bytes());
            return Ok(folder);
        }
        let tree = self.tree(node.tree)?;
        let key = Key::new(node.ino, INODE_ITEM, 0);
        let mut found = self.search(tree, key, key)?;
        match found.pop() {
            Some((_, data)) if data.len() >= 160 => Ok(data),
            Some(_) => Err(BAD),
            None => Err("not found"),
        }
    }

    /// Refuses immutable and append-only files and folders.
    pub(super) fn unprotected(inode: &[u8]) -> Result<()> {
        if le64(inode, 64)? & PROTECTED != 0 {
            return Err("btrfs: protected against changes (immutable or append-only)");
        }
        Ok(())
    }

    /// Changes an inode item and marks it as written in this transaction; `modified` for a change of the content.
    pub(super) fn update_inode(
        &mut self,
        node: Node,
        modified: bool,
        change: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let (generation, now) = (self.txn.generation, crate::clock::unix_time());
        let key = Key::new(node.ino, INODE_ITEM, 0);
        self.modify(node.tree, key, |items| {
            let inode = item(items, key)?;
            if inode.len() < 160 {
                return Err(BAD);
            }
            change(inode)?;
            inode[8..16].copy_from_slice(&generation.to_le_bytes());
            let sequence = le64(inode, 72)?.wrapping_add(1);
            inode[72..80].copy_from_slice(&sequence.to_le_bytes());
            for time in if modified { &[124, 136][..] } else { &[124][..] } {
                inode[*time..*time + 8].copy_from_slice(&now.to_le_bytes());
                inode[*time + 8..*time + 12].fill(0);
            }
            Ok(())
        })
    }
}
