//! Deleting files and folders.

use super::*;
use entries::Change;
use index::Tree;

const NO: &str = "NTFS: this file cannot be deleted yet";

impl Ntfs {
    /// Deletes a file: its directory entries, its record and its clusters.
    pub(super) fn delete(&mut self, path: &str) -> Result<()> {
        // the directory entry goes first: a file nobody can find does no harm
        let updates = self.removal(path, false)?;
        self.commit(updates)
    }

    /// What deleting `path` writes; nothing is written here. `emptied`: a folder counts as empty.
    pub(super) fn removal(&mut self, path: &str, emptied: bool) -> Result<Vec<Update>> {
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
        let (mut at, mut parent, mut names) = (le(&record, 0x14, 2)? as usize, None, Vec::new());
        let mut streams = Vec::new(); // the attributes whose clusters become free
        while let Some(a) = attr_at(&record, at) {
            match le(a, 0, 4)? as u32 {
                AT_STANDARD_INFO | AT_SECURITY => {}
                AT_INDEX_ROOT if folder && a[8] == 0 && utf16_is(attr_name(a)?, "$I30") => {
                    let value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?;
                    if !emptied && (le(value, 20, 4)? != 0x20 || le(value, 28, 1)? != 0) {
                        return Err("NTFS: the folder is not empty");
                    }
                }
                // a folder that once was big keeps its (empty) index blocks
                kind @ (AT_INDEX_ALLOC | AT_BITMAP) if folder && utf16_is(attr_name(a)?, "$I30") => {
                    if a[8] != 0 {
                        streams.push((kind, "$I30"));
                    }
                }
                AT_FILE_NAME => {
                    let value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?;
                    let directory = le(value, 0, 8)?;
                    if a[8] != 0 || parent.is_some_and(|p| p != directory) {
                        return Err(NO);
                    }
                    parent = Some(directory);
                    let units: Vec<u16> = get(value, 0x42, le(value, 0x40, 1)? as usize * 2)?
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    names.push(units);
                }
                AT_DATA if !folder && attr_name(a)?.is_empty() => {
                    if a[8] != 0 {
                        streams.push((AT_DATA, ""));
                    }
                }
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
        // 1. the directory entries; there must be one per name, or one would be left pointing to a free record
        if self.change_entries(directory, drecord.clone(), number, &[], Change::Find)?.found != names.len() {
            return Err("damaged NTFS directory index");
        }
        let upcase = self.upcase()?;
        let mut tree = Tree::open(self, directory, &drecord, &upcase, &[])?;
        for name in &names {
            tree.remove(name, number)?;
        }
        let mut updates = tree.emit()?;

        // 2. the file record is marked free
        let mut freed = record.clone();
        freed[0x16] &= !1; // not in use
        freed[0x12] = 0; // no links
        protect(&mut freed)?;
        updates.push(self.record_update(number, freed));

        // 3. the record number and the clusters are free again
        let mft_bits = self.attr(0, AT_BITMAP, "")?.ok_or(DAMAGED)?;
        if mft_bits.resident || mft_bits.size > 8 << 20 || (number as usize / 8) >= mft_bits.size as usize {
            return Err("NTFS: cannot use the MFT bitmap");
        }
        let mut bits = alloc::vec![0; mft_bits.size as usize];
        self.read_attr(&mft_bits, 0, &mut bits)?;
        bits[number as usize / 8] &= !(1 << (number % 8));
        updates.push(bit_update(&mft_bits, &bits, number as usize / 8, number as usize / 8));
        updates.extend(self.release(number, &streams, tree.taken())?);
        Ok(updates)
    }

    /// The write that marks the clusters of these attributes of record `number` as free; `taken` stay marked, the planned
    /// directory index needs them.
    fn release(&self, number: u64, streams: &[(u32, &str)], taken: &[(u64, u64)]) -> Result<Option<Update>> {
        if streams.is_empty() {
            return Ok(None);
        }
        let bitmap = self.attr(REC_BITMAP, AT_DATA, "")?.ok_or(DAMAGED)?;
        if bitmap.resident || bitmap.size > 16 << 20 || bitmap.size * 8 < self.clusters {
            return Err("NTFS: cannot use this volume's cluster bitmap");
        }
        let mut clusters = alloc::vec![0; bitmap.size as usize];
        self.read_attr(&bitmap, 0, &mut clusters)?;
        let (mut low, mut high) = (usize::MAX, 0);
        for &(kind, name) in streams {
            let attribute = self.attr(number, kind, name)?.ok_or(DAMAGED)?;
            if attribute.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0 || attribute.compression_unit != 0 {
                return Err(COMPRESSED);
            }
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
        }
        for &(start, len) in taken {
            for c in start..(start + len).min(self.clusters) {
                clusters[c as usize / 8] |= 1 << (c % 8);
            }
        }
        Ok((low != usize::MAX).then(|| bit_update(&bitmap, &clusters, low, high)))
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
