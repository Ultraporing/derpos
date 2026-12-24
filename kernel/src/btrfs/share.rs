//! Copy on write of blocks that subvolumes and their snapshots share. The shared block itself is never written, so a
//! snapshot stays as it was; what changes are the references to everything below it, as Linux keeps them:
//!
//! - a block several trees point at, copied by the tree it belongs to, from then on holds its children by itself
//!   ("full back reference"), and the copy takes over the references of the tree,
//! - copied by another tree, the copy adds references of that tree to all children,
//! - the last user of such a block also takes away the references the block itself held.

use super::refs::{DATA_FLAG, EXTENT_ITEM, FULL_BACKREF, METADATA_ITEM, Ref, TREE_FLAG};
use super::txn::{item, leaf_items};
use super::*;

/// Block header flag: written for a relocation (balance). Such a block stays in the tree afterwards and is like any
/// other. The high byte of the flags counts the format of back references.
pub(super) const RELOC_FLAG: u64 = 2;

/// Only the trees of files and folders are ever shared.
pub(super) fn shareable(tree: u64) -> bool {
    tree == 5 || (256..=u64::MAX - 256).contains(&tree)
}

impl Btrfs {
    /// Adjusts the references for a copy of `block` (not yet made) that `tree` is about to use in its place. The
    /// caller then drops the tree's own reference to the old block, which frees it if that was the last.
    pub(super) fn unshare(&mut self, block: &[u8], tree: u64) -> Result<()> {
        let (bytenr, header, owner) = (le64(block, 48)?, le64(block, 56)?, le64(block, 88)?);
        if header >> 56 != 1 {
            return Err("btrfs: a tree block of a kind that cannot be copied");
        }
        let key = Key::new(bytenr, METADATA_ITEM, *block.get(100).ok_or(BAD)? as u64);
        let (refs, flags) = self.extent_refs(key)?;
        if refs == 0 || flags & (DATA_FLAG | TREE_FLAG) != TREE_FLAG {
            return Err("damaged btrfs: a tree block without references");
        }
        let full = flags & FULL_BACKREF != 0;
        if refs > 1 {
            if owner == tree && !full {
                // the references of the tree go to the copy, the old block gets its own
                self.child_refs(block, Ref::Parent(bytenr), true)?;
                return self.set_full_backref(key);
            }
            return self.child_refs(block, Ref::Tree(tree), true);
        }
        if full {
            self.child_refs(block, Ref::Tree(tree), true)?;
            return self.child_refs(block, Ref::Parent(bytenr), false);
        }
        if owner != tree {
            return Err("damaged btrfs: a tree block of another tree");
        }
        Ok(())
    }

    fn set_full_backref(&mut self, key: Key) -> Result<()> {
        self.modify(super::refs::EXTENT_TREE, key, |items| {
            let data = item(items, key)?;
            let flags = le64(data, 16)? | FULL_BACKREF;
            data[16..24].copy_from_slice(&flags.to_le_bytes());
            Ok(())
        })
    }

    /// Adds or removes the references of `holder` (a tree, or the block itself) to everything `block` points at.
    fn child_refs(&mut self, block: &[u8], holder: Ref, more: bool) -> Result<()> {
        let level = block[100];
        if level > 0 {
            let count = le32(block, 96)? as usize;
            if level >= 8 || HEADER + count.saturating_mul(33) > block.len() {
                return Err(BAD);
            }
            for i in 0..count {
                let child = le64(block, HEADER + i * 33 + 17)?;
                self.change_ref(Key::new(child, METADATA_ITEM, level as u64 - 1), holder, more)?;
            }
            return Ok(());
        }
        for (key, data) in leaf_items(block)? {
            if key.kind != EXTENT_DATA {
                continue;
            }
            match data.get(20) {
                Some(0) => continue, // inline
                Some(1 | 2) if data.len() >= 53 => {}
                _ => return Err(BAD),
            }
            let (disk, length, skip) = (le64(&data, 21)?, le64(&data, 29)?, le64(&data, 37)?);
            if disk == 0 {
                continue; // a hole
            }
            let what = match holder {
                Ref::Parent(leaf) => Ref::SharedData(leaf),
                Ref::Tree(root) => Ref::Data { root, ino: key.object, offset: key.offset.wrapping_sub(skip) },
                _ => return Err(BAD),
            };
            self.change_ref(Key::new(disk, EXTENT_ITEM, length), what, more)?;
        }
        Ok(())
    }
}
