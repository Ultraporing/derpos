//! Chunks (logical to physical addresses) and reading B-trees.

use super::*;
use crate::crc32c::crc32c;

/// What `each` calls.
pub(super) type Visit<'a> = dyn FnMut(Key, &[u8]) -> Result<()> + 'a;

/// The most blocks one walk through a tree reads.
const MAX_VISITS: u32 = 1 << 17;

/// Does a block fit below a block of level `above` (`None`: it is a root)?
pub(super) fn check_level(block: &[u8], above: Option<u8>) -> Result<()> {
    let level = *block.get(100).ok_or(BAD)?;
    let fits = match above {
        None => level < 8,
        Some(above) => above.checked_sub(1) == Some(level) && le32(block, 96)? != 0,
    };
    if fits { Ok(()) } else { Err("damaged btrfs: a tree of the wrong shape") }
}

impl Btrfs {
    pub(super) fn physical(&self, logical: u64) -> Result<u64> {
        for c in &self.chunks {
            if logical >= c.start && logical - c.start < c.length {
                return c.physical.checked_add(logical - c.start).ok_or("damaged btrfs: unmapped block");
            }
        }
        Err("damaged btrfs: unmapped block")
    }

    fn read_volume(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    /// Reads `out.len()` bytes at a logical address, which may span chunks.
    pub(super) fn read_logical(&self, logical: u64, out: &mut [u8]) -> Result<()> {
        self.read_copy(logical, out, false)
    }

    fn read_copy(&self, mut logical: u64, mut out: &mut [u8], second: bool) -> Result<()> {
        while !out.is_empty() {
            let chunk = self
                .chunks
                .iter()
                .find(|c| logical >= c.start && logical - c.start < c.length)
                .ok_or("damaged btrfs: unmapped block")?;
            let here = ((chunk.length - (logical - chunk.start)) as usize).min(out.len());
            let (head, rest) = out.split_at_mut(here);
            let start = if second { chunk.mirror.ok_or("damaged btrfs: no second copy")? } else { chunk.physical };
            self.read_volume(start.checked_add(logical - chunk.start).ok_or("damaged btrfs: unmapped block")?, head)?;
            logical = logical.checked_add(here as u64).ok_or("damaged btrfs: unmapped block")?;
            out = rest;
        }
        Ok(())
    }

    pub(super) fn tree_block(&self, logical: u64) -> Result<Vec<u8>> {
        if let Some(block) = self.txn.dirty.get(&logical) {
            return Ok(block.clone());
        }
        let mut block = alloc::vec![0u8; self.node_size];
        for second in [false, true] {
            if self.read_copy(logical, &mut block, second).is_ok() && self.intact(&block, logical)? {
                return Ok(block);
            }
        }
        Err("damaged btrfs: bad tree block")
    }

    /// Is this the block asked for, with a matching checksum?
    fn intact(&self, block: &[u8], logical: u64) -> Result<bool> {
        let sum_ok = !self.checksums || le32(block, 0)? == crc32c(block.get(32..).ok_or(BAD)?);
        Ok(sum_ok && le64(block, 48)? == logical)
    }

    /// The block at `logical` below a block of level `above` (`None` for a root). Levels go down one at a time and
    /// only a root may be empty, so no walk runs in a circle; `visits` stops trees that fan out without end.
    fn walk_block(&self, logical: u64, above: Option<u8>, visits: &mut u32) -> Result<Vec<u8>> {
        *visits += 1;
        if *visits > MAX_VISITS {
            return Err(BAD);
        }
        let block = self.tree_block(logical)?;
        check_level(&block, above)?;
        Ok(block)
    }

    /// The last key of a tree that is smaller than `bound`.
    pub(super) fn last_before(&self, tree: Tree, bound: Key) -> Result<Option<Key>> {
        self.last_in(tree.bytenr, bound, None, &mut 0)
    }

    fn last_in(&self, logical: u64, bound: Key, above: Option<u8>, visits: &mut u32) -> Result<Option<Key>> {
        let block = self.walk_block(logical, above, visits)?;
        let (count, level) = (le32(&block, 96)? as usize, block[100]);
        let size = if level == 0 { 25 } else { 33 };
        if HEADER + count.saturating_mul(size) > block.len() {
            return Err(BAD);
        }
        for i in (0..count).rev() {
            let at = HEADER + i * size;
            let key = Key::read(&block, at)?;
            if key >= bound {
                continue;
            }
            if level == 0 {
                return Ok(Some(key));
            }
            if let Some(found) = self.last_in(le64(&block, at + 17)?, bound, Some(level), visits)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// All items of a tree with `low <= key <= high`, in key order.
    pub(super) fn search(&self, tree: Tree, low: Key, high: Key) -> Result<Vec<(Key, Vec<u8>)>> {
        let mut out = Vec::new();
        self.each(tree, low, high, &mut |key, data| {
            if out.len() >= 1 << 20 {
                return Err("btrfs: more records than DerpOS takes at once (a very fragmented file)");
            }
            out.push((key, data.to_vec()));
            Ok(())
        })?;
        Ok(out)
    }

    /// `visit` for every item of a tree with `low <= key <= high`, in key order.
    pub(super) fn each(&self, tree: Tree, low: Key, high: Key, visit: &mut Visit) -> Result<()> {
        self.descend(tree.bytenr, (low, high), visit, None, &mut 0)
    }

    fn descend(
        &self,
        logical: u64,
        (low, high): (Key, Key),
        visit: &mut Visit,
        above: Option<u8>,
        visits: &mut u32,
    ) -> Result<()> {
        let block = self.walk_block(logical, above, visits)?;
        let (count, level) = (le32(&block, 96)? as usize, block[100]);
        if level == 0 {
            if HEADER + count.saturating_mul(25) > block.len() {
                return Err(BAD);
            }
            for i in 0..count {
                let at = HEADER + i * 25;
                let key = Key::read(&block, at)?;
                if key < low {
                    continue;
                }
                if key > high {
                    break;
                }
                let (offset, size) = (le32(&block, at + 17)? as usize, le32(&block, at + 21)? as usize);
                let data = block.get(HEADER + offset..HEADER + offset + size).ok_or(BAD)?;
                visit(key, data)?;
            }
            return Ok(());
        }
        if HEADER + count.saturating_mul(33) > block.len() {
            return Err(BAD);
        }
        for i in 0..count {
            let at = HEADER + i * 33;
            let key = Key::read(&block, at)?;
            if key > high {
                break;
            }
            // the child covers keys up to the next one
            if i + 1 < count && Key::read(&block, at + 33)? <= low {
                continue;
            }
            self.descend(le64(&block, at + 17)?, (low, high), visit, Some(level), visits)?;
        }
        Ok(())
    }

    pub(super) fn tree(&mut self, id: u64) -> Result<Tree> {
        if id == 5 || self.trees.iter().any(|t| t.id == id) || id >= 256 {
            if let Some(t) = self.trees.iter().find(|t| t.id == id) {
                return Ok(*t);
            }
            let items = self.search(self.root_tree, Key::new(id, ROOT_ITEM, 0), Key::new(id, ROOT_ITEM, u64::MAX))?;
            let (_, root) = items.last().ok_or("not found")?;
            let tree = Tree { id, bytenr: le64(root, 176)? };
            self.trees.push(tree);
            return Ok(tree);
        }
        Err(BAD)
    }
}
