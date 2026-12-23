//! Recovery of a journal that was not checkpointed (a crash of DerpOS or Linux). The whole log is read and checked
//! first; only then are blocks written. Every step can be repeated, so a crash during the replay is harmless.

use super::*;
use alloc::collections::BTreeMap;

/// More revoked blocks than any real log names; a crafted journal could list a thousand million.
const MAX_REVOKED: usize = 1 << 20;

/// Adds a block to the revoke list of a transaction. The list is made a set again whenever it is full, so it stays
/// near the number of different blocks (at most `MAX_REVOKED`), and running out of memory is an error, not a panic.
fn revoke(set: &mut Vec<u64>, target: u64, blocks: u64) -> Result<()> {
    if target >= blocks {
        return Err(DAMAGED);
    }
    if set.len() == set.capacity() {
        set.sort_unstable();
        set.dedup();
        if set.len() >= MAX_REVOKED {
            return Err(DAMAGED);
        }
        set.try_reserve_exact(set.len().max(64)).map_err(|_| "out of memory for the ext4 journal")?;
    }
    set.push(target);
    Ok(())
}

/// Where the newest committed copy of a block lies, and whether its first bytes were escaped.
type Copies = BTreeMap<u64, (u32, bool)>;

struct Scan {
    copies: Copies,
    /// The sequence number behind the last committed transaction.
    next: u32,
}

impl Journal {
    fn after(&self, block: u32) -> u32 {
        if block + 1 >= self.length { self.first } else { block + 1 }
    }

    fn tail_ok(&self, block: &[u8]) -> bool {
        if !self.checksums() {
            return true;
        }
        let mut copy = block.to_vec();
        let at = copy.len() - 4;
        put32(&mut copy, at, 0);
        crc32c::update(self.seed, &copy) == be32(block, at)
    }

    fn commit_ok(&self, block: &[u8]) -> bool {
        if !self.checksums() {
            // The old whole-transaction CRC (compat feature) is not verified, as without any checksum.
            return true;
        }
        let mut copy = block.to_vec();
        put32(&mut copy, 0x10, 0);
        crc32c::update(self.seed, &copy) == be32(block, 0x10)
    }

    /// Reads the tags of a descriptor into `pending`; returns the last journal block used and whether all data
    /// checksums are right.
    fn descriptor(
        &self,
        ext: &Ext4,
        block: &[u8],
        mut at: u32,
        sequence: u32,
        pending: &mut Vec<(u64, u32, bool)>,
        budget: &mut u32,
    ) -> Result<(u32, bool)> {
        let limit = block.len() - if self.checksums() { 4 } else { 0 };
        let size = self.tag_bytes();
        let mut ok = self.tail_ok(block);
        let mut offset = 12;
        while offset + size <= limit {
            let tag = &block[offset..offset + size];
            let v3 = self.incompat & CSUM_V3 != 0;
            let flags = if v3 { be32(tag, 4) } else { u16::from_be_bytes([tag[6], tag[7]]) as u32 };
            let mut target = be32(tag, 0) as u64;
            if self.incompat & BIT64 != 0 {
                target |= (be32(tag, 8) as u64) << 32;
            }
            at = self.after(at);
            *budget = budget.checked_sub(1).ok_or(DAMAGED)?;
            if self.checksums() {
                let data = ext.block(self.physical(at)?)?;
                let sum = self.data_sum(sequence, &data);
                ok &= if v3 { sum == be32(tag, 12) } else { sum as u16 == u16::from_be_bytes([tag[4], tag[5]]) };
            }
            pending.push((target, at, flags & ESCAPE != 0));
            offset += size + if flags & SAME_UUID != 0 { 0 } else { 16 };
            if flags & LAST_TAG != 0 {
                break;
            }
        }
        Ok((at, ok))
    }

    /// The block numbers of a revoke block, of a volume of `blocks` blocks. False: a wrong checksum.
    fn revoked(&self, block: &[u8], blocks: u64, out: &mut Vec<u64>) -> Result<bool> {
        let limit = block.len() - if self.checksums() { 4 } else { 0 };
        let count = be32(block, 12) as usize;
        if !(16..=limit).contains(&count) {
            return Ok(false);
        }
        let size = if self.incompat & BIT64 != 0 { 8 } else { 4 };
        for e in block[16..count].chunks_exact(size) {
            let low = be32(e, size - 4) as u64;
            revoke(out, if size == 8 { (be32(e, 0) as u64) << 32 | low } else { low }, blocks)?;
        }
        Ok(self.tail_ok(block))
    }

    /// Collects what the committed transactions wrote. A transaction without a commit block is the end of the log;
    /// a committed one with a wrong checksum is refused.
    fn scan(&self, ext: &Ext4) -> Result<Scan> {
        let mut scan = Scan { copies: Copies::new(), next: self.sequence() };
        let mut at = self.start();
        if at < self.first || at >= self.length {
            return Err(DAMAGED);
        }
        // A log is never longer than the journal: this also ends a loop around a damaged one.
        let mut budget = self.length - self.first;
        let (mut pending, mut revoked, mut bad) = (Vec::new(), Vec::new(), false);
        while budget > 0 {
            budget -= 1;
            let block = ext.block(self.physical(at)?)?;
            if be32(&block, 0) != MAGIC || be32(&block, 8) != scan.next {
                break;
            }
            match be32(&block, 4) {
                DESCRIPTOR => {
                    let (last, ok) = self.descriptor(ext, &block, at, scan.next, &mut pending, &mut budget)?;
                    (at, bad) = (last, bad | !ok);
                }
                REVOKE => bad |= !self.revoked(&block, ext.blocks, &mut revoked)?,
                COMMIT => {
                    if bad || !self.commit_ok(&block) {
                        return Err("ext4 journal checksum mismatch: run e2fsck");
                    }
                    for (target, copy, escaped) in pending.drain(..) {
                        if target >= ext.blocks || self.holds(target) {
                            return Err(DAMAGED);
                        }
                        scan.copies.insert(target, (copy, escaped));
                    }
                    for target in revoked.drain(..) {
                        scan.copies.remove(&target);
                    }
                    scan.next = scan.next.wrapping_add(1);
                }
                _ => break,
            }
            at = self.after(at);
        }
        Ok(scan)
    }
}

/// The ext4 superblock without "needs recovery".
fn clear_recover(ext: &Ext4) -> Result<()> {
    let mut sb = [0u8; 1024];
    ext.volume.read(2, &mut sb)?;
    let checksummed = rd32(&sb, 0x64) & 0x400 != 0; // metadata_csum
    if super::super::rd16(&sb, 0x38) != 0xEF53 || checksummed && rd32(&sb, 0x3FC) != crc32c::update(!0, &sb[..0x3FC]) {
        return Err("damaged ext4 superblock after the journal replay: run e2fsck");
    }
    let incompat = rd32(&sb, 0x60) & !super::super::RECOVER;
    sb[0x60..0x64].copy_from_slice(&incompat.to_le_bytes());
    if checksummed {
        let sum = crc32c::update(!0, &sb[..0x3FC]);
        sb[0x3FC..].copy_from_slice(&sum.to_le_bytes());
    }
    ext.volume.write(2, &sb)?;
    ext.volume.flush()
}

/// Brings a volume marked "needs recovery" up to date. `ext` must be opened again afterwards. Returns the number
/// of blocks written back.
pub(in super::super) fn replay(ext: &Ext4, journal_inode: u32) -> Result<usize> {
    let mut journal = Journal::open(ext, journal_inode)?;
    let mut count = 0;
    if journal.start() != 0 {
        let scan = journal.scan(ext)?;
        for (&target, &(copy, escaped)) in &scan.copies {
            let mut data = ext.block(journal.physical(copy)?)?;
            if escaped {
                put32(&mut data, 0, MAGIC);
            }
            ext.volume.write(target * (ext.block_size / 512) as u64, &data)?;
        }
        count = scan.copies.len();
        ext.volume.flush()?;
        journal.set_log(ext, 0, scan.next.wrapping_add(1))?;
        ext.volume.flush()?;
    }
    clear_recover(ext)?;
    Ok(count)
}
