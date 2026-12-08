//! Chunks (logical to physical addresses) and reading B-trees.

use super::*;

impl Btrfs {
    pub(super) fn physical(&self, logical: u64) -> Result<u64> {
        for c in &self.chunks {
            if logical >= c.start && logical - c.start < c.length {
                return Ok(c.physical + (logical - c.start));
            }
        }
        Err("damaged btrfs: unmapped block")
    }

    pub(super) fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    /// Reads `out.len()` bytes at a logical address, which may span chunks.
    pub(super) fn read_logical(&self, mut logical: u64, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            let chunk = self
                .chunks
                .iter()
                .find(|c| logical >= c.start && logical - c.start < c.length)
                .ok_or("damaged btrfs: unmapped block")?;
            let here = ((chunk.length - (logical - chunk.start)) as usize).min(out.len());
            let (head, rest) = out.split_at_mut(here);
            self.read_at(chunk.physical + (logical - chunk.start), head)?;
            logical += here as u64;
            out = rest;
        }
        Ok(())
    }

    pub(super) fn tree_block(&self, logical: u64) -> Result<Vec<u8>> {
        let mut block = alloc::vec![0u8; self.node_size];
        self.read_logical(logical, &mut block)?;
        if le64(&block, 48)? != logical {
            return Err("damaged btrfs: wrong tree block");
        }
        Ok(block)
    }

    /// All items of a tree with `low <= key <= high`, in key order.
    pub(super) fn search(&self, tree: Tree, low: Key, high: Key) -> Result<Vec<(Key, Vec<u8>)>> {
        let mut out = Vec::new();
        self.descend(tree.bytenr, low, high, &mut out, 0)?;
        Ok(out)
    }

    fn descend(&self, logical: u64, low: Key, high: Key, out: &mut Vec<(Key, Vec<u8>)>, depth: u32) -> Result<()> {
        if depth > 10 || out.len() > 1 << 20 {
            return Err(BAD);
        }
        let block = self.tree_block(logical)?;
        let (count, level) = (le32(&block, 96)? as usize, block[100]);
        if level == 0 {
            if HEADER + count * 25 > block.len() {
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
                out.push((key, data.to_vec()));
            }
            return Ok(());
        }
        if HEADER + count * 33 > block.len() {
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
            self.descend(le64(&block, at + 17)?, low, high, out, depth + 1)?;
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
