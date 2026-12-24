//! The blocks of a file: the eight extents in its record and the further ones in the extents tree.

use super::node::{Key, Tree, Which};
use super::{Fork, Hfs};
use crate::block::Result;
use alloc::vec::Vec;

pub(super) const DATA: u8 = 0;
pub(super) const RESOURCE: u8 = 0xFF;
/// More pieces than this and the file is not written: every eight of them are a record in the extents tree.
const MAX_PIECES: usize = 8192;

fn extent_record(kind: u8, id: u32, start: u32, extents: &[(u32, u32)]) -> Vec<u8> {
    let mut out = alloc::vec![0u8; 76];
    out[1] = 10; // key length
    out[2] = kind;
    out[4..8].copy_from_slice(&id.to_be_bytes());
    out[8..12].copy_from_slice(&start.to_be_bytes());
    for (i, &(block, count)) in extents.iter().enumerate() {
        out[12 + 8 * i..16 + 8 * i].copy_from_slice(&block.to_be_bytes());
        out[16 + 8 * i..20 + 8 * i].copy_from_slice(&count.to_be_bytes());
    }
    out
}

impl Hfs {
    pub(super) fn extents_tree(&self) -> Result<Tree> {
        self.open_tree(Which::Extents, Fork::read(&self.header, 192)?)
    }

    /// Writes `data` into free blocks and returns the fork that names them (overflow records are inserted).
    pub(super) fn store_data(&mut self, kind: u8, id: u32, data: &[u8]) -> Result<Fork> {
        let extents = self.allocate((data.len() as u64).div_ceil(self.block_size), 0)?;
        if extents.len() > MAX_PIECES {
            return Err("no space left on the HFS+ volume (the free space is in too many pieces)");
        }
        self.write_blocks(&extents, data)?;
        let mut blocks = 0u32;
        for (i, piece) in extents.chunks(8).enumerate() {
            if i > 0 {
                let mut tree = self.extents_tree()?;
                self.insert(&mut tree, extent_record(kind, id, blocks, piece))?;
            }
            blocks += piece.iter().map(|e| e.1).sum::<u32>();
        }
        let first = extents.iter().take(8).copied().collect();
        Ok(Fork { size: data.len() as u64, blocks: u64::from(blocks), extents: first })
    }

    /// Forgets the blocks of a fork: removes its overflow records and returns all its extents, to be released.
    pub(super) fn drop_fork(&mut self, inline: &Fork, id: u32, kind: u8) -> Result<Vec<(u32, u32)>> {
        let tree = self.extents_tree()?;
        let full = self.complete(inline, id, kind, &tree)?;
        if full.mapped() != full.blocks {
            return Err("damaged HFS+: the extents of a file do not add up");
        }
        // one record per eight extents after the first eight, keyed by the first block it maps
        let mut mapped = inline.mapped();
        while mapped < full.blocks {
            let start = mapped as u32;
            let mut tree = self.extents_tree()?;
            let wanted = Key::Extent(kind, id, start);
            let record = self.get(&tree, &wanted)?.ok_or("damaged HFS+: missing extents")?;
            mapped += super::record_extents(&record)?.iter().map(|e| u64::from(e.1)).sum::<u64>();
            self.delete(&mut tree, &wanted)?;
        }
        Ok(full.extents)
    }
}
