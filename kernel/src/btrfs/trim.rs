//! Cutting down a file of very many extents before it is removed or shortened. One transaction holds all it changes
//! in memory, so the tail goes in pieces, each a transaction of its own. After a power cut or an error in between,
//! the file is there, shorter than before but never shorter than asked for.

use super::*;

/// Extent items one transaction removes.
const STEP: u64 = 1 << 16;

impl Btrfs {
    /// Leaves the file at `path` with fewer than `STEP` extent items from `len` on. `removing`: the name goes next,
    /// so nothing is cut while another name keeps the data.
    pub(super) fn trim(&mut self, path: &str, len: u64, removing: bool) -> Result<()> {
        if !self.writable {
            return Ok(()); // the change itself says why not
        }
        let Ok(node) = self.lookup(path) else { return Ok(()) };
        let inode = self.inode_item(node)?;
        let links = le32(&inode, 40)?;
        if le32(&inode, 52)? & 0xF000 != 0x8000 || removing && links > 1 || le64(&inode, 16)? <= len {
            return Ok(());
        }
        let sector = self.sector_size()?;
        let from = len.checked_next_multiple_of(sector).ok_or(BAD)?;
        let tree = self.tree(node.tree)?;
        let key = |offset| Key::new(node.ino, EXTENT_DATA, offset);
        let (mut count, mut cuts) = (0u64, Vec::new());
        self.each(tree, key(from), key(u64::MAX), &mut |key, _| {
            if count != 0 && count % STEP == 0 {
                if key.offset % sector != 0 {
                    return Err(BAD);
                }
                cuts.push(key.offset);
            }
            count += 1;
            Ok(())
        })?;
        for &cut in cuts.iter().rev() {
            self.transact(|fs| {
                fs.writable_tree(node.tree)?;
                fs.change_content(node, cut, &[], cut)
            })?;
        }
        Ok(())
    }
}
