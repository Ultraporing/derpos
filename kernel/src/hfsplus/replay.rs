//! Replaying a journal that holds transactions (journal.rs).

use super::journal::{CHECK_BLOCKS, FIRST_LIST, Journal, PIECE, add_to_checksum, get32, get64};
use super::txn::UNMOUNTED;
use super::{BAD_JOURNAL as BAD, Hfs, be32};
use crate::block::Result;
use alloc::vec::Vec;

impl Hfs {
    /// Checks all pending transactions and lists their blocks: (place on the volume, place in the ring, length).
    fn pending_blocks(&self, journal: &Journal) -> Result<Vec<(u64, u64, u64)>> {
        let little = journal.little;
        let volume = self.volume.sectors * 512;
        let mut blocks = Vec::new();
        let mut buffer = crate::mem::file_buffer(PIECE)?;
        let mut at = journal.start;
        let mut last = 0;
        // no pending part is longer than the ring
        let mut left = journal.size - journal.unit;
        while at != journal.end {
            let list = self.list_at(journal, at)?.ok_or(BAD)?;
            let count = u16::from_le_bytes([list[2], list[3]]);
            let count = usize::from(if little { count } else { count.swap_bytes() });
            let flags = get32(&list, 12, little)?;
            last = get32(&list, 28, little)?;
            if count == 0 || 16 + count * 16 > list.len() {
                return Err(BAD);
            }
            left = left.checked_sub(journal.list_size).ok_or(BAD)?;
            at = journal.advance(at, journal.list_size);
            // the first entry only links the lists of a transaction
            for i in 1..count {
                let entry = 16 + i * 16;
                let number = get64(&list, entry, little)?;
                let size = u64::from(get32(&list, entry + 8, little)?);
                if size == 0 || size % journal.unit != 0 {
                    return Err(BAD);
                }
                left = left.checked_sub(size).ok_or(BAD)?;
                // a block the file system gave up again
                if number != u64::MAX {
                    let expected = get32(&list, entry + 12, little)?;
                    if flags & CHECK_BLOCKS != 0 && expected != 0 {
                        let mut sum = 0;
                        self.ring_pieces(journal, at, size, &mut buffer, &mut |_, piece| {
                            sum = add_to_checksum(sum, piece);
                            Ok(())
                        })?;
                        if !sum != expected {
                            return Err(BAD);
                        }
                    }
                    let place = number.checked_mul(journal.unit).ok_or(BAD)?;
                    let end = place.checked_add(size).filter(|&end| end <= volume).ok_or(BAD)?;
                    if place < journal.at + journal.size && end > journal.at {
                        return Err(BAD);
                    }
                    blocks.try_reserve(1).map_err(|_| "out of memory")?;
                    blocks.push((place, at, size));
                }
                at = journal.advance(at, size);
            }
        }
        // xnu writes its header lazily: a later transaction may be there and partly in place already. It goes by the
        // sequence numbers to find it.
        if last != 0
            && let Some(list) = self.list_at(journal, journal.end)?
            && get32(&list, 12, little)? & FIRST_LIST != 0
            && get32(&list, 28, little)?.wrapping_sub(last) <= 1
        {
            return Err("HFS+: the journal holds more than its header says: let macOS replay it");
        }
        Ok(blocks)
    }

    /// `length` bytes of the ring from `at` on, a buffer at a time; `visit` gets the bytes done before each.
    fn ring_pieces(
        &self,
        journal: &Journal,
        at: u64,
        length: u64,
        buffer: &mut [u8],
        visit: &mut dyn FnMut(u64, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut done = 0;
        while done < length {
            let here = (length - done).min(buffer.len() as u64) as usize;
            self.ring_read(journal, journal.advance(at, done), &mut buffer[..here])?;
            visit(done, &buffer[..here])?;
            done += here as u64;
        }
        Ok(())
    }

    /// Puts the blocks of all pending transactions in their places and empties the journal. Everything is checked
    /// before the first write. The volume header says "not unmounted" until all else is in place, and the headers the
    /// journal holds are written last: a power cut never leaves a volume that looks clean and is half replayed.
    pub(super) fn replay(&mut self, journal: &mut Journal) -> Result<()> {
        let blocks = self.pending_blocks(journal)?;
        let second = (self.volume.sectors - 2) * 512;
        let mut buffer = crate::mem::file_buffer(PIECE)?;
        // the volume header as it is, then the one the journal brings; the second header only if it brings one
        let mut first_header = self.header.clone();
        let mut second_header = None;
        let mut marked = self.header.clone();
        let attributes = be32(&marked, 4)? & !UNMOUNTED;
        marked[4..8].copy_from_slice(&attributes.to_be_bytes());
        self.volume.write(2, &marked)?;
        self.volume.flush()?;
        for &(place, at, size) in &blocks {
            self.ring_pieces(journal, at, size, &mut buffer, &mut |done, piece| {
                let start = place + done;
                let mut from = 0;
                for (n, sector) in piece.chunks(512).enumerate() {
                    let offset = start + n as u64 * 512;
                    if offset != 1024 && offset != second {
                        continue;
                    }
                    if offset == 1024 {
                        first_header.copy_from_slice(sector);
                    } else {
                        second_header = Some(sector.to_vec());
                    }
                    if n * 512 > from {
                        self.volume.write((start + from as u64) / 512, &piece[from..n * 512])?;
                    }
                    from = n * 512 + 512;
                }
                if from < piece.len() {
                    self.volume.write((start + from as u64) / 512, &piece[from..])?;
                }
                Ok(())
            })?;
        }
        self.volume.flush()?;
        self.volume.write(2, &first_header)?;
        if let Some(header) = second_header {
            self.volume.write(second / 512, &header)?;
        }
        self.volume.flush()?;
        journal.start = journal.end;
        self.volume.write(journal.at / 512, &journal.header())?;
        self.volume.flush()
    }
}
