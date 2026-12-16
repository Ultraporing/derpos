//! Writing a planned change out to the disk.

use super::*;

impl Writer {
    pub(super) fn write_block_run(&self, block: u64, data: &[u8]) -> Result<()> {
        let bs = self.bs();
        let count = data.len().div_ceil(bs) as u64;
        if block < self.ext.first_data_block || block >= self.ext.blocks || count > self.ext.blocks - block {
            return Err(DAMAGED);
        }
        let per = (bs / 512) as u64;
        let whole = data.len() / bs * bs;
        for (i, chunk) in data[..whole].chunks(64 * 1024).enumerate() {
            self.ext.volume.write(block * per + (i * 128) as u64, chunk)?;
        }
        if whole < data.len() {
            let mut last = alloc::vec![0u8; bs];
            last[..data.len() - whole].copy_from_slice(&data[whole..]);
            self.ext.volume.write((block + (whole / bs) as u64) * per, &last)?;
        }
        Ok(())
    }

    pub(super) fn write_superblock(&mut self, clean: bool) -> Result<()> {
        let state = rd16(&self.superblock, 0x3A);
        wr16(&mut self.superblock, 0x3A, if clean { state | 1 } else { state & !1 });
        if self.metadata_csum() {
            let sum = crc32c::update(!0, &self.superblock[..0x3FC]);
            wr32(&mut self.superblock, 0x3FC, sum);
        }
        self.ext.volume.write(2, &self.superblock)?;
        self.ext.volume.flush()
    }

    pub(super) fn write_metadata(&mut self, tx: &Tx) -> Result<()> {
        self.write_superblock(false)?;
        for directories in [tx.unlink, !tx.unlink] {
            for (&block, data) in &tx.blocks {
                if tx.directories.contains(&block) == directories
                    && !tx.fresh.contains(&block)
                    && !tx.ordered.contains(&block)
                {
                    self.write_block_run(block, data)?;
                }
            }
            self.ext.volume.flush()?;
        }
        for block in &tx.ordered {
            self.write_block_run(*block, tx.blocks.get(block).ok_or(DAMAGED)?)?;
            self.ext.volume.flush()?;
        }
        wr32(&mut self.superblock, 0x0C, tx.free_blocks as u32);
        if self.ext.incompat & crate::ext4::IS_64BIT != 0 {
            wr32(&mut self.superblock, 0x158, (tx.free_blocks >> 32) as u32);
        }
        wr32(&mut self.superblock, 0x10, tx.free_inodes);
        self.write_superblock(true)
    }

    pub(super) fn commit(&mut self, tx: Tx) -> Result<()> {
        // Content and new blocks go where nothing refers to yet.
        for &(block, data) in &tx.data {
            self.write_block_run(block, data)?;
        }
        for (block, data) in &tx.owned {
            self.write_block_run(*block, data)?;
        }
        for block in &tx.fresh {
            self.write_block_run(*block, tx.blocks.get(block).ok_or(DAMAGED)?)?;
        }
        self.ext.volume.flush()?;
        if tx.blocks.is_empty() {
            // Only content changed in place: no metadata to update.
            return Ok(());
        }
        let result = self.write_metadata(&tx);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub(super) fn change<'a>(&mut self, plan: impl FnOnce(&Writer, &mut Tx<'a>) -> Result<()>) -> Result<()> {
        if self.failed {
            return Err("an earlier write failed: run e2fsck before writing again");
        }
        self.ext.last = None;
        let mut tx = self.new_tx();
        plan(self, &mut tx)?;
        self.commit(tx)
    }
}
