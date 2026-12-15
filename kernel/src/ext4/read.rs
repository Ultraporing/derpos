//! The content of a file: extent trees and legacy block maps, whole or as a positional read.

use super::{
    ENCRYPTED, EXTENTS, Ext4, INLINE_DATA, Inode, TYPE_DIR, TYPE_FILE, TYPE_LINK, TYPE_MASK, max_file, rd16, rd32,
};
use crate::block::Result;
use alloc::vec::Vec;

/// File content being assembled; `blocks_left` bounds the work on damaged trees.
struct Reader {
    data: Vec<u8>,
    blocks_left: u64,
}

impl Ext4 {
    /// Copies `count` blocks starting at `physical` to file block `logical`.
    fn copy_run(&self, r: &mut Reader, logical: u64, physical: u64, count: u64) -> Result<()> {
        let bs = self.block_size;
        let size = r.data.len();
        let start = (logical as usize).saturating_mul(bs);
        if start >= size {
            return Ok(());
        }
        let end = size.min(start.saturating_add(count as usize * bs));
        let whole = (end - start) / bs * bs;
        let mut done = 0;
        while done < whole {
            let n = (whole - done).min(64 * 1024);
            self.read_blocks(physical + (done / bs) as u64, &mut r.data[start + done..start + done + n])?;
            done += n;
        }
        if start + whole < end {
            let last = self.block(physical + (whole / bs) as u64)?;
            r.data[start + whole..end].copy_from_slice(&last[..end - start - whole]);
        }
        Ok(())
    }

    fn walk_extents(&self, r: &mut Reader, node: &[u8], max_depth: u16) -> Result<()> {
        const BAD: &str = "damaged ext4 extent tree";
        if node.len() < 12 || rd16(node, 0) != 0xF30A {
            return Err(BAD);
        }
        let (entries, depth) = (rd16(node, 2) as usize, rd16(node, 6));
        if entries > (node.len() - 12) / 12 || depth > max_depth {
            return Err(BAD);
        }
        for e in node[12..12 + entries * 12].chunks(12) {
            r.blocks_left = r.blocks_left.checked_sub(1).ok_or(BAD)?;
            if depth == 0 {
                let length = rd16(e, 4);
                if length <= 32768 {
                    // longer means unwritten: reads as zeros
                    let start = (rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64;
                    self.copy_run(r, rd32(e, 0) as u64, start, length as u64)?;
                }
            } else {
                let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
                let child = self.block(child)?;
                self.walk_extents(r, &child, depth - 1)?;
            }
        }
        Ok(())
    }

    /// Legacy block map. Level 0 is a data block.
    fn walk_map(&self, r: &mut Reader, block: u32, level: u32, logical: &mut u64) -> Result<()> {
        let per = (self.block_size / 4) as u64;
        if logical.saturating_mul(self.block_size as u64) >= r.data.len() as u64 {
            return Ok(());
        }
        if block == 0 {
            *logical += per.pow(level);
            return Ok(());
        }
        if level == 0 {
            self.copy_run(r, *logical, block as u64, 1)?;
            *logical += 1;
            return Ok(());
        }
        r.blocks_left = r.blocks_left.checked_sub(1).ok_or("damaged ext4 block map")?;
        for entry in self.block(block as u64)?.chunks(4) {
            self.walk_map(r, rd32(entry, 0), level - 1, logical)?;
        }
        Ok(())
    }

    pub(super) fn content(&self, inode: &Inode, limit: u64) -> Result<Vec<u8>> {
        if inode.flags & ENCRYPTED != 0 {
            return Err("encrypted file (fscrypt) not supported");
        }
        if inode.flags & INLINE_DATA != 0 {
            return Err("inline-data files not supported yet");
        }
        if inode.size > limit {
            return Err("file too large");
        }
        let mut r = Reader { data: alloc::vec![0; inode.size as usize], blocks_left: 100_000 };
        if inode.flags & EXTENTS != 0 {
            self.walk_extents(&mut r, &inode.map, 5)?;
        } else {
            let mut logical = 0;
            for i in 0..15 {
                let level = if i < 12 { 0 } else { i as u32 - 11 };
                self.walk_map(&mut r, rd32(&inode.map, i * 4), level, &mut logical)?;
            }
        }
        Ok(r.data)
    }

    /// Where file block `logical` lives: (physical block, or None for a hole or unwritten extent; how many blocks
    /// the answer holds). Only the tree blocks on the way are read.
    fn map_block(&self, inode: &Inode, logical: u64) -> Result<(Option<u64>, u64)> {
        const BAD: &str = "damaged ext4 extent tree";
        let mut node: Vec<u8> = inode.map.to_vec();
        let mut limit = u64::MAX; // first logical block the current node does not cover
        let mut expect: Option<u16> = None;
        loop {
            if node.len() < 12 || rd16(&node, 0) != 0xF30A {
                return Err(BAD);
            }
            let (entries, depth) = (rd16(&node, 2) as usize, rd16(&node, 6));
            if entries > (node.len() - 12) / 12 || depth > 5 || expect.is_some_and(|d| d != depth) {
                return Err(BAD);
            }
            let list = &node[12..12 + entries * 12];
            if depth == 0 {
                for e in list.chunks(12) {
                    let start = rd32(e, 0) as u64;
                    let raw = rd16(e, 4) as u64;
                    let (unwritten, length) = if raw > 32768 { (true, raw - 32768) } else { (false, raw) };
                    if logical < start {
                        return Ok((None, start.min(limit).saturating_sub(logical).max(1)));
                    }
                    if logical < start + length {
                        let off = logical - start;
                        let physical = ((rd16(e, 6) as u64) << 32 | rd32(e, 8) as u64).saturating_add(off);
                        return Ok(((!unwritten).then_some(physical), length - off));
                    }
                }
                return Ok((None, limit.saturating_sub(logical).max(1)));
            }
            let pick = list.chunks(12).rposition(|e| rd32(e, 0) as u64 <= logical);
            let Some(i) = pick else {
                let first = list.chunks(12).next().map_or(limit, |e| rd32(e, 0) as u64);
                return Ok((None, first.min(limit).saturating_sub(logical).max(1)));
            };
            if let Some(next) = list.chunks(12).nth(i + 1) {
                limit = limit.min(rd32(next, 0) as u64);
            }
            let e = &list[i * 12..i * 12 + 12];
            let child = (rd16(e, 8) as u64) << 32 | rd32(e, 4) as u64;
            node = self.block(child)?;
            expect = Some(depth - 1);
        }
    }

    /// Reads `dst.len()` bytes starting `skip` bytes into block `block`.
    fn read_mapped(&self, block: u64, skip: usize, dst: &mut [u8]) -> Result<()> {
        let bs = self.block_size;
        let mut done = 0;
        let mut at = block;
        if skip != 0 || dst.len() < bs {
            let data = self.block(at)?;
            let n = dst.len().min(bs - skip);
            dst[..n].copy_from_slice(&data[skip..skip + n]);
            done = n;
            at += 1;
        }
        let whole = (dst.len() - done) / bs * bs;
        let mut part = 0;
        while part < whole {
            let n = (whole - part).min(64 * 1024);
            self.read_blocks(at + (part / bs) as u64, &mut dst[done + part..done + part + n])?;
            part += n;
        }
        done += whole;
        at += (whole / bs) as u64;
        if done < dst.len() {
            let data = self.block(at)?;
            let n = dst.len() - done;
            dst[done..].copy_from_slice(&data[..n]);
        }
        Ok(())
    }

    /// Positional read of a regular file's content.
    pub(super) fn read_range(&self, inode: &Inode, offset: u64, out: &mut [u8]) -> Result<usize> {
        match inode.mode & TYPE_MASK {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            TYPE_LINK => return Err("is a symbolic link (not followed yet)"),
            _ => return Err("not a regular file"),
        }
        if inode.flags & ENCRYPTED != 0 {
            return Err("encrypted file (fscrypt) not supported");
        }
        if inode.flags & INLINE_DATA != 0 {
            return Err("inline-data files not supported yet");
        }
        if offset >= inode.size {
            return Ok(0);
        }
        let n = (out.len() as u64).min(inode.size - offset) as usize;
        let out = &mut out[..n];
        if inode.flags & EXTENTS == 0 {
            let all = self.content(inode, max_file())?;
            out.copy_from_slice(&all[offset as usize..offset as usize + n]);
            return Ok(n);
        }
        let bs = self.block_size as u64;
        let mut done = 0;
        while done < n {
            let pos = offset + done as u64;
            let within = (pos % bs) as usize;
            let (physical, run) = self.map_block(inode, pos / bs)?;
            let seg = (run.saturating_mul(bs) - within as u64).min((n - done) as u64) as usize;
            match physical {
                Some(p) => self.read_mapped(p, within, &mut out[done..done + seg])?,
                None => out[done..done + seg].fill(0),
            }
            done += seg;
        }
        Ok(n)
    }
}
