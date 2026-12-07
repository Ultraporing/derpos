//! Extent trees: reading, rebuilding and releasing.

use super::*;

impl Writer {
    pub(super) fn walk(
        &self,
        tx: &Tx,
        seed: u32,
        node: &[u8],
        depth: Option<u16>,
        out: &mut Vec<Extent>,
        index: &mut Vec<u64>,
    ) -> Result<()> {
        if node.len() < 12 || rd16(node, 0) != 0xF30A {
            return Err(DAMAGED);
        }
        let (entries, level) = (rd16(node, 2) as usize, rd16(node, 6));
        if entries > (node.len() - 12) / 12 || level > 5 || depth.is_some_and(|d| d != level) {
            return Err(DAMAGED);
        }
        for e in node[12..12 + entries * 12].chunks(12) {
            if level == 0 {
                let raw = rd16(e, 4) as u64;
                let unwritten = raw > 32768;
                let x = Extent {
                    logical: rd32(e, 0) as u64,
                    physical: (rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64,
                    length: if unwritten { raw - 32768 } else { raw },
                    unwritten,
                };
                let ordered = out.last().is_none_or(|p| p.logical + p.length <= x.logical);
                if x.length == 0 || !ordered || x.physical >= self.ext.blocks || out.len() >= 100_000 {
                    return Err(DAMAGED);
                }
                out.push(x);
            } else {
                let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
                if index.len() >= 4096 || index.contains(&child) {
                    return Err(DAMAGED);
                }
                index.push(child);
                let data = self.peek(tx, child)?;
                if self.metadata_csum() {
                    let tail = 12 + rd16(&data, 4) as usize * 12;
                    if tail + 4 > data.len() || rd32(&data, tail) != crc32c::update(seed, &data[..tail]) {
                        return Err(CHECKSUM);
                    }
                }
                self.walk(tx, seed, &data, Some(level - 1), out, index)?;
            }
        }
        Ok(())
    }

    /// All extents and all tree blocks of an inode.
    pub(super) fn extents(&self, tx: &Tx, node: &Node) -> Result<(Vec<Extent>, Vec<u64>)> {
        let (mut out, mut index) = (Vec::new(), Vec::new());
        self.walk(tx, self.inode_seed(node), &node.raw[0x28..0x28 + 60], None, &mut out, &mut index)?;
        Ok((out, index))
    }

    /// Writes a new extent tree into the inode: inline, or with up to four
    /// leaf blocks. Returns the number of leaf blocks.
    pub(super) fn build_tree(&self, tx: &mut Tx, node: &mut Node, extents: &[Extent], goal: u32) -> Result<u64> {
        let header = |b: &mut [u8], entries: usize, max: usize, depth: u16| {
            wr16(b, 0, 0xF30A);
            wr16(b, 2, entries as u16);
            wr16(b, 4, max as u16);
            wr16(b, 6, depth);
        };
        let entry = |b: &mut [u8], at: usize, x: &Extent| {
            wr32(b, at, x.logical as u32);
            wr16(b, at + 4, (x.length + if x.unwritten { 32768 } else { 0 }) as u16);
            wr16(b, at + 6, (x.physical >> 32) as u16);
            wr32(b, at + 8, x.physical as u32);
        };
        let mut root = [0u8; 60];
        let mut leaves = 0;
        if extents.len() <= 4 {
            header(&mut root, extents.len(), 4, 0);
            for (i, x) in extents.iter().enumerate() {
                entry(&mut root, 12 + i * 12, x);
            }
        } else {
            let per = (self.bs() - 12) / 12;
            let chunks: Vec<&[Extent]> = extents.chunks(per).collect();
            if chunks.len() > 4 {
                return Err("free space too fragmented");
            }
            header(&mut root, chunks.len(), 4, 1);
            let seed = self.inode_seed(node);
            for (i, chunk) in chunks.iter().enumerate() {
                let block = self.allocate(tx, 1, goal)?[0].0;
                let mut leaf = alloc::vec![0u8; self.bs()];
                header(&mut leaf, chunk.len(), per, 0);
                for (j, x) in chunk.iter().enumerate() {
                    entry(&mut leaf, 12 + j * 12, x);
                }
                if self.metadata_csum() {
                    let tail = 12 + per * 12;
                    let sum = crc32c::update(seed, &leaf[..tail]);
                    wr32(&mut leaf, tail, sum);
                }
                tx.fresh.insert(block);
                tx.blocks.insert(block, leaf);
                wr32(&mut root, 12 + i * 12, chunk[0].logical as u32);
                wr32(&mut root, 16 + i * 12, block as u32);
                wr16(&mut root, 20 + i * 12, (block >> 32) as u16);
                leaves += 1;
            }
        }
        node.raw[0x28..0x28 + 60].copy_from_slice(&root);
        let flags = node.flags() | EXTENTS;
        node.set_flags(flags);
        Ok(leaves)
    }

    /// Frees everything an inode's block map holds (not the xattr block).
    pub(super) fn release_content(&self, tx: &mut Tx, node: &Node) -> Result<()> {
        if node.flags() & EXTENTS != 0 {
            let (extents, index) = self.extents(tx, node)?;
            for x in extents {
                self.release(tx, x.physical, x.length)?;
            }
            for block in index {
                self.release(tx, block, 1)?;
            }
            return Ok(());
        }
        let no_blocks = match node.kind() {
            TYPE_FILE | TYPE_DIR => false,
            TYPE_LINK => node.size() < 60,
            _ => true, // devices, pipes, sockets
        };
        if no_blocks || node.raw[0x28..0x28 + 60].iter().all(|&b| b == 0) {
            Ok(())
        } else {
            Err("block-mapped (pre-ext4) files cannot be changed")
        }
    }
}
