//! Committing a planned change through the journal (ordered mode): content first, then the metadata into the log,
//! the commit block, the metadata at its place, and the log is empty again. After a crash at any point the volume is
//! either unchanged or completely changed once the journal is replayed.

use super::*;

impl Writer {
    fn set_recover(&mut self, on: bool) -> Result<()> {
        let incompat = rd32(&self.superblock, 0x60);
        let incompat = if on { incompat | crate::ext4::RECOVER } else { incompat & !crate::ext4::RECOVER };
        wr32(&mut self.superblock, 0x60, incompat);
        self.seal_superblock();
        self.ext.volume.write(2, &self.superblock)
    }

    /// The metadata of `tx`, plus the block with the superblock (the free counts belong to the transaction).
    pub(super) fn write_journaled(&mut self, tx: &Tx) -> Result<()> {
        let bs = self.bs();
        let home = (1024 / bs) as u64;
        let mut first = self.ext.block(home)?;
        // Old counts until the commit; the flag must be on the disk before the commit block is.
        self.set_recover(true)?;
        self.set_counts(tx);
        self.seal_superblock();
        first[1024 % bs..][..1024].copy_from_slice(&self.superblock);
        let mut blocks: Vec<(u64, &[u8])> = alloc::vec![(home, &first[..])];
        blocks.extend(tx.blocks.iter().filter(|b| !tx.fresh.contains(b.0)).map(|(&n, d)| (n, &d[..])));

        let journal = self.journal.as_mut().ok_or(DAMAGED)?;
        journal.log(&self.ext, &blocks)?;
        self.ext.volume.flush()?;
        journal.commit(&self.ext, blocks.len(), self.time)?;
        self.ext.volume.flush()?;
        // Checkpoint.
        for &(block, data) in &blocks[1..] {
            self.write_block_run(block, data)?;
        }
        self.ext.volume.write(2, &self.superblock)?;
        self.ext.volume.flush()?;
        self.journal.as_mut().ok_or(DAMAGED)?.clear(&self.ext)?;
        self.ext.volume.flush()?;
        self.set_recover(false)?;
        self.ext.volume.flush()
    }
}
