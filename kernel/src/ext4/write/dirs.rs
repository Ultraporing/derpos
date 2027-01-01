//! Directory blocks: lookup, insert, grow and delete.

use super::*;

impl Writer {
    pub(super) fn directory_blocks(&self, tx: &Tx, dir: &Node) -> Result<Vec<u64>> {
        let bs = self.bs() as u64;
        let size = dir.size();
        if dir.flags() & EXTENTS == 0 {
            return Err("block-mapped (pre-ext4) directories cannot be changed");
        }
        if size > crate::mem::file_limit() {
            return Err("directory too large");
        }
        if size == 0 || size % bs != 0 {
            return Err(DAMAGED);
        }
        let mut out = Vec::new();
        for x in self.extents(tx, dir)?.0 {
            if x.unwritten || x.logical != out.len() as u64 || x.length > size / bs - x.logical {
                return Err(DAMAGED);
            }
            for i in 0..x.length {
                let block = x.physical + i;
                if block >= self.ext.blocks || self.is_reserved(block) {
                    return Err(DAMAGED);
                }
                out.push(block);
            }
        }
        if out.len() as u64 != size / bs {
            return Err(DAMAGED);
        }
        Ok(out)
    }

    pub(super) fn records(&self, block: &[u8]) -> Result<Vec<Record>> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < block.len() {
            if at + 8 > block.len() {
                return Err(DAMAGED);
            }
            let r = Record {
                at,
                length: rd16(block, at + 4) as usize,
                inode: rd32(block, at),
                name_length: block[at + 6] as usize,
            };
            if r.length < 8 || r.length % 4 != 0 || at + r.length > block.len() || 8 + r.name_length > r.length {
                return Err(DAMAGED);
            }
            out.push(r);
            at += r.length;
        }
        Ok(out)
    }

    pub(super) fn has_tail(&self, block: &[u8]) -> bool {
        let t = &block[block.len() - 12..];
        rd32(t, 0) == 0 && rd16(t, 4) == 12 && t[6] == 0 && t[7] == 0xDE
    }

    /// Bytes of a leaf block that hold entries.
    pub(super) fn leaf_end(&self) -> usize {
        self.bs() - if self.metadata_csum() { 12 } else { 0 }
    }

    /// A directory block with verified checksum, and its records without the
    /// tail. None for hash index blocks of an htree directory.
    pub(super) fn leaf(
        &self,
        tx: &Tx,
        dir: &Node,
        number: usize,
        block: u64,
    ) -> Result<Option<(Vec<u8>, Vec<Record>)>> {
        let data = self.peek(tx, block)?;
        let mut records = self.records(&data)?;
        let indexed = dir.flags() & INDEX != 0;
        // An index node looks like one empty record; the root like "." and ".."
        let index_node = records.len() == 1 && records[0].inode == 0 && records[0].length == self.bs();
        if indexed && number != 0 && index_node {
            return Ok(None);
        }
        if self.metadata_csum() && !(indexed && number == 0) {
            let end = self.leaf_end();
            if !self.has_tail(&data) || rd32(&data, end + 8) != crc32c::update(self.inode_seed(dir), &data[..end]) {
                return Err(CHECKSUM);
            }
            records.pop();
            if records.last().map_or(0, |r| r.at + r.length) != end {
                return Err(DAMAGED);
            }
        }
        Ok(Some((data, records)))
    }

    /// `store_leaf` for a block that was just allocated.
    pub(super) fn store_new(&self, tx: &mut Tx, dir: &Node, block: u64, data: Vec<u8>) {
        self.store_leaf(tx, dir, block, data);
        tx.directories.remove(&block);
        tx.fresh.insert(block);
    }

    pub(super) fn store_leaf(&self, tx: &mut Tx, dir: &Node, block: u64, mut data: Vec<u8>) {
        if self.metadata_csum() {
            let end = self.leaf_end();
            let sum = crc32c::update(self.inode_seed(dir), &data[..end]);
            wr32(&mut data, end + 8, sum);
        }
        tx.directories.insert(block);
        tx.blocks.insert(block, data);
    }

    /// Calls `found` for every live entry until it returns false.
    pub(super) fn scan(&self, tx: &Tx, dir: &Node, mut found: impl FnMut(u32, &[u8]) -> bool) -> Result<()> {
        for (number, block) in self.directory_blocks(tx, dir)?.into_iter().enumerate() {
            let Some((data, records)) = self.leaf(tx, dir, number, block)? else { continue };
            for r in records {
                if r.inode != 0 && r.name_length != 0 && !found(r.inode, &data[r.at + 8..r.at + 8 + r.name_length]) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub(super) fn find(&self, tx: &Tx, dir: &Node, name: &[u8]) -> Result<Option<u32>> {
        let mut result = None;
        self.scan(tx, dir, |inode, n| {
            if n == name {
                result = Some(inode);
            }
            result.is_none()
        })?;
        Ok(result)
    }

    /// The parent directory of `path` and the last component.
    pub(super) fn parent<'p>(&self, tx: &Tx, path: &'p str) -> Result<(Node, &'p [u8])> {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let name = parts.pop().ok_or("cannot change the root directory")?.as_bytes();
        if name.len() > 255 || name == b"." || name == b".." || name.contains(&0) {
            return Err("invalid name");
        }
        let mut node = self.load(tx, ROOT)?;
        for part in parts {
            if node.kind() != TYPE_DIR {
                return Err("not a directory");
            }
            if node.flags() & 0x4000_0800 != 0 {
                return Err("encrypted or case-folded directory");
            }
            let number = self.find(tx, &node, part.as_bytes())?.ok_or("not found")?;
            node = self.load(tx, number)?;
        }
        if node.kind() != TYPE_DIR {
            return Err("not a directory");
        }
        if node.flags() & FROZEN != 0 {
            return Err("directory is protected (immutable, append-only, encrypted or similar)");
        }
        Ok((node, name))
    }

    pub(super) fn goal_of(&self, node: &Node) -> u32 {
        (node.number - 1) / self.ext.inodes_per_group
    }

    /// Adds an entry; the caller stores `dir` afterwards.
    pub(super) fn insert(&self, tx: &mut Tx, dir: &mut Node, name: &[u8], inode: u32, kind: u8) -> Result<()> {
        if dir.flags() & INDEX != 0 {
            return self.insert_indexed(tx, dir, name, inode, kind);
        }
        let need = record_size(name.len());
        let blocks = self.directory_blocks(tx, dir)?;
        for (number, &block) in blocks.iter().enumerate() {
            let Some((mut data, records)) = self.leaf(tx, dir, number, block)? else { return Err(DAMAGED) };
            for r in records {
                let used = if r.inode == 0 { 0 } else { record_size(r.name_length) };
                if r.length < used + need {
                    continue;
                }
                if used != 0 {
                    wr16(&mut data, r.at + 4, used as u16);
                }
                put_record(&mut data, r.at + used, r.length - used, inode, name, kind);
                self.store_leaf(tx, dir, block, data);
                return Ok(());
            }
        }
        // Every block is full: append one.
        let new = self.grow(tx, dir, &blocks, 1)?[0];
        let end = self.leaf_end();
        let mut data = alloc::vec![0u8; self.bs()];
        put_record(&mut data, 0, end, inode, name, kind);
        if self.metadata_csum() {
            put_record(&mut data, end, 12, 0, b"", 0xDE);
        }
        self.store_new(tx, dir, new, data);
        Ok(())
    }

    /// Appends `count` blocks to a directory (their content is up to the
    /// caller). At most once per directory and transaction.
    pub(super) fn grow(&self, tx: &mut Tx, dir: &mut Node, blocks: &[u64], count: usize) -> Result<Vec<u64>> {
        let size = dir.size() + (count * self.bs()) as u64;
        if size > crate::mem::file_limit() {
            return Err("directory too large");
        }
        let goal = self.goal_of(dir);
        let new: Vec<u64> = self
            .allocate(tx, count as u64, goal)?
            .into_iter()
            .flat_map(|(start, length)| start..start + length)
            .collect();
        let (mut extents, index) = self.extents(tx, dir)?;
        for (i, &block) in new.iter().enumerate() {
            match extents.last_mut() {
                Some(x) if x.physical + x.length == block && x.length < 32768 => x.length += 1,
                _ => extents.push(Extent {
                    logical: (blocks.len() + i) as u64,
                    physical: block,
                    length: 1,
                    unwritten: false,
                }),
            }
        }
        let leaves = self.build_tree(tx, dir, &extents, goal)?;
        for block in index {
            self.release(tx, block, 1)?;
        }
        dir.set_size(size);
        let xattr = (dir.xattr_block() != 0) as u64;
        dir.set_blocks((blocks.len() + count) as u64 + leaves + xattr, self.bs());
        Ok(new)
    }

    pub(super) fn delete_entry(&self, tx: &mut Tx, dir: &Node, name: &[u8]) -> Result<u64> {
        for (number, block) in self.directory_blocks(tx, dir)?.into_iter().enumerate() {
            let Some((mut data, records)) = self.leaf(tx, dir, number, block)? else { continue };
            let mut previous: Option<Record> = None;
            for r in records {
                if r.inode != 0 && &data[r.at + 8..r.at + 8 + r.name_length] == name {
                    // The root block of an htree has no tail to update.
                    if dir.flags() & INDEX != 0 && number == 0 {
                        return Err(DAMAGED);
                    }
                    match previous {
                        Some(p) => {
                            wr16(&mut data, p.at + 4, (p.length + r.length) as u16);
                            data[r.at..r.at + r.length].fill(0);
                        }
                        None => {
                            wr32(&mut data, r.at, 0);
                            data[r.at + 6..r.at + r.length].fill(0);
                        }
                    }
                    self.store_leaf(tx, dir, block, data);
                    return Ok(block);
                }
                previous = Some(r);
            }
        }
        Err("not found")
    }
}
