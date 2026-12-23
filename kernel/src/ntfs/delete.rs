//! Deleting files and folders.

use super::*;
use entries::Change;

impl Ntfs {
    /// Deletes a file: its directory entries, its record and its clusters.
    pub(super) fn delete(&mut self, path: &str) -> Result<()> {
        // the directory entry goes first: a file nobody can find does no harm
        for update in self.removal(path, false)? {
            self.write_runs(&update.runs, update.offset, &update.data)?;
            self.volume.flush()?;
        }
        Ok(())
    }

    /// What deleting `path` writes; nothing is written here. `emptied`: a folder counts as empty.
    pub(super) fn removal(&mut self, path: &str, emptied: bool) -> Result<Vec<Update>> {
        const NO: &str = "NTFS: this file cannot be deleted yet";
        if !self.writable {
            return Err("read-only filesystem");
        }
        let (number, record) = self.lookup(path)?;
        let folder = le(&record, 0x16, 2)? & REC_IS_DIR != 0;
        if number < 24 {
            return Err(NO);
        }
        self.check_special(number, &record)?;
        // only what is understood completely may be freed
        let (mut at, mut parent, mut names, mut data) = (le(&record, 0x14, 2)? as usize, None, 0, None);
        while let Some(a) = attr_at(&record, at) {
            match le(a, 0, 4)? as u32 {
                AT_STANDARD_INFO | AT_SECURITY => {}
                AT_INDEX_ROOT if folder && a[8] == 0 && utf16_is(attr_name(a)?, "$I30") => {
                    let value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?;
                    if !emptied && (le(value, 20, 4)? != 0x20 || le(value, 28, 1)? != 0) {
                        return Err("NTFS: the folder is not empty");
                    }
                }
                AT_FILE_NAME => {
                    let directory = le(a, le(a, 0x14, 2)? as usize, 8)?;
                    if a[8] != 0 || parent.is_some_and(|p| p != directory) {
                        return Err(NO);
                    }
                    (parent, names) = (Some(directory), names + 1);
                }
                AT_DATA if attr_name(a)?.is_empty() => data = Some(a),
                _ => return Err(NO), // other streams, security, reparse data...
            }
            at += a.len();
        }
        let parent = parent.ok_or(DAMAGED)?;
        let directory = parent & REF_MASK;
        self.check_name(path, directory, &record)?;
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        let drecord = self.entry_record(parent)?;
        if directory < mirrored || find_in_record(&drecord, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(NO);
        }
        // 1. the directory entries (leaf entries only)
        let entries = self.change_entries(directory, drecord, number, &[], Change::Remove)?;
        let mut updates = entries.updates;
        if entries.found != names {
            return Err("damaged NTFS directory index");
        }

        // 2. the file record is marked free
        let mut freed = record.clone();
        freed[0x16] &= !1; // not in use
        freed[0x12] = 0; // no links
        protect(&mut freed)?;
        updates.push(Update {
            runs: self.mft.clone(),
            offset: number * self.record_size as u64,
            data: freed,
            protect: false,
        });

        // 3. the record number and the clusters are free again
        let mft_bits = self.attr(0, AT_BITMAP, "")?.ok_or(DAMAGED)?;
        if mft_bits.resident || mft_bits.size > 8 << 20 || (number as usize / 8) >= mft_bits.size as usize {
            return Err("NTFS: cannot use the MFT bitmap");
        }
        let mut bits = alloc::vec![0; mft_bits.size as usize];
        self.read_attr(&mft_bits, 0, &mut bits)?;
        bits[number as usize / 8] &= !(1 << (number % 8));
        updates.push(bit_update(&mft_bits, &bits, number as usize / 8, number as usize / 8));
        if let Some(a) = data {
            let mut piece = Attr::default();
            self.add_piece(a, &mut piece, true)?;
            if !piece.resident {
                let attribute = self.attr(number, AT_DATA, "")?.ok_or(DAMAGED)?;
                if attribute.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0 || attribute.compression_unit != 0 {
                    return Err(COMPRESSED);
                }
                let bitmap = self.attr(REC_BITMAP, AT_DATA, "")?.ok_or(DAMAGED)?;
                if bitmap.resident || bitmap.size > 16 << 20 || bitmap.size * 8 < self.clusters {
                    return Err("NTFS: cannot use this volume's cluster bitmap");
                }
                let mut clusters = alloc::vec![0; bitmap.size as usize];
                self.read_attr(&bitmap, 0, &mut clusters)?;
                let (mut low, mut high) = (usize::MAX, 0);
                for run in &attribute.runs {
                    if run.lcn == SPARSE {
                        continue;
                    }
                    for c in run.lcn..run.lcn + run.len {
                        let (byte, bit) = (c as usize / 8, c % 8);
                        if clusters.get(byte).is_none_or(|b| b >> bit & 1 == 0) {
                            return Err("damaged NTFS: file clusters are not marked as used");
                        }
                        clusters[byte] &= !(1 << bit);
                        (low, high) = (low.min(byte), high.max(byte));
                    }
                }
                if low != usize::MAX {
                    updates.push(bit_update(&bitmap, &clusters, low, high));
                }
            }
        }
        Ok(updates)
    }

    /// The record must have the name it was found by, in the folder it was found in. An entry that does not (left
    /// over by an interrupted rename) points to a file that lives under another name: freeing it would lose that one.
    fn check_name(&mut self, path: &str, directory: u64, record: &[u8]) -> Result<()> {
        let (folder, name) = path.trim_end_matches('/').rsplit_once('/').ok_or(BAD_NAME)?;
        let wide: Vec<u16> = name.encode_utf16().collect();
        let upcase = self.upcase()?;
        let in_folder = self.lookup(folder)?.0 == directory;
        let mut at = le(record, 0x14, 2)? as usize;
        while let Some(a) = attr_at(record, at) {
            if in_folder && le(a, 0, 4)? as u32 == AT_FILE_NAME && a[8] == 0 {
                let value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?;
                let units: Vec<u16> = get(value, 0x42, le(value, 0x40, 1)? as usize * 2)?
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                if collate(&units, &wide, &upcase) == core::cmp::Ordering::Equal {
                    return Ok(());
                }
            }
            at += a.len();
        }
        Err("NTFS: this entry does not match the file's own name (an interrupted rename?): run chkdsk")
    }
}
