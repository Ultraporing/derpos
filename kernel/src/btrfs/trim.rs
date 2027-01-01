//! Cutting down a file of very many extents before it is removed or shortened. One transaction holds all it changes
//! in memory, so the tail goes in pieces, each a transaction of its own. Everything the change could be refused for
//! is checked before the first piece. After a power cut or a disk error in between, the file is there, shorter than
//! before but never shorter than asked for.

use super::*;
use core::sync::atomic::{AtomicU64, Ordering};

/// Extent items one transaction removes. `tools/fshost` makes it small: a file of more would need a large volume.
pub static STEP: AtomicU64 = AtomicU64::new(1 << 16);

impl Btrfs {
    /// Leaves the file at `path` with fewer than `STEP` extent items from `len` on. `removing`: the name goes next,
    /// so nothing is cut while another name keeps the data.
    pub(super) fn trim(&mut self, path: &str, len: u64, removing: bool) -> Result<()> {
        if !self.writable {
            return Ok(()); // the change itself says why not
        }
        let Ok(node) = self.lookup(path) else { return Ok(()) };
        let inode = self.inode_item(node)?;
        let (links, size) = (le32(&inode, 40)?, le64(&inode, 16)?);
        // (a removal also takes the preallocated room past the end, of which there may be much)
        if le32(&inode, 52)? & 0xF000 != 0x8000 || removing && links > 1 || !removing && size <= len {
            return Ok(());
        }
        let sector = self.sector_size()?;
        let from = len.checked_next_multiple_of(sector).ok_or(BAD)?;
        let (cuts, last) = self.cut_points(node, from, sector)?;
        if cuts.is_empty() {
            return Ok(()); // one transaction does it all
        }
        self.writable_tree(node.tree)?;
        Self::unprotected(&inode)?;
        if removing {
            self.check_unlink(path, node.ino)?;
        } else if le64(&inode, 64)? & write::NODATASUM == 0 && len % sector != 0 {
            // the last sector that stays is written anew: its checksum has to match
            if let Some(extent) = last {
                self.verify_extent(&extent)?;
            }
        }
        for &cut in cuts.iter().rev() {
            self.transact(|fs| {
                fs.writable_tree(node.tree)?;
                // past the end there is only preallocated room to let go of: the file must not grow up to it
                if cut >= size { fs.drop_past(node, cut) } else { fs.change_content(node, cut, &[], cut) }
            })?;
        }
        Ok(())
    }

    /// Removes the extent items from `at` on, which lies past the end of the file; its size stays.
    fn drop_past(&mut self, node: Node, at: u64) -> Result<()> {
        let tree = self.tree(node.tree)?;
        let key = |offset| Key::new(node.ino, EXTENT_DATA, offset);
        let mut removed = 0u64;
        for (key, data) in self.search(tree, key(at), key(u64::MAX))? {
            removed = removed.checked_add(self.remove_extent(node, key, &data)?).ok_or(BAD)?;
        }
        self.update_inode(node, false, |inode| {
            let used = le64(inode, 24)?.checked_sub(removed).ok_or(BAD)?;
            inode[24..32].copy_from_slice(&used.to_le_bytes());
            Ok(())
        })
    }

    /// Where to cut: every `STEP`th extent item from `from` on. Where there is any cut, every item is checked for what
    /// would stop a change of the file (without one, the change itself sees to that). Also returns the extent with
    /// data that holds byte `from - 1`.
    fn cut_points(&mut self, node: Node, from: u64, sector: u64) -> Result<(Vec<u64>, Option<Vec<u8>>)> {
        let step = STEP.load(Ordering::Relaxed);
        let tree = self.tree(node.tree)?;
        let key = |offset| Key::new(node.ino, EXTENT_DATA, offset);
        let (mut count, mut end, mut cuts, mut last) = (0u64, 0u64, Vec::new(), None);
        let mut damage = None;
        self.each(tree, key(0), key(u64::MAX), &mut |key, data| {
            if key.offset >= from {
                if count != 0 && count % step == 0 {
                    cuts.push(key.offset);
                }
                count += 1;
            }
            match extent_end(key.offset, data, sector) {
                Ok(next) if key.offset >= end => {
                    end = next;
                    if data[20] == 1 && le64(data, 21)? != 0 && key.offset < from && end >= from {
                        last = Some(data.to_vec());
                    }
                }
                Ok(_) => damage = damage.or(Some(BAD)),
                Err(e) => damage = damage.or(Some(e)),
            }
            Ok(())
        })?;
        if let Some(e) = damage.filter(|_| !cuts.is_empty()) {
            return Err(e);
        }
        Ok((cuts, last))
    }
}

/// Where the extent item at file offset `offset` ends, if it is of a kind that can be changed.
fn extent_end(offset: u64, data: &[u8], sector: u64) -> Result<u64> {
    if data.len() < 21 || data[17..20] != [0; 3] {
        return Err("btrfs: the file has a kind of extent that cannot be changed");
    }
    let length = match data[20] {
        0 if offset == 0 => le64(data, 8)?,
        1 | 2 if data.len() >= 53 && offset % sector == 0 => le64(data, 45)?,
        _ => return Err(BAD),
    };
    offset.checked_add(length).ok_or(BAD)
}
