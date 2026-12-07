//! Deleting files and folders.

use super::*;

impl Ntfs {
    /// Deletes a file: its directory entries, its record and its clusters.
    pub(super) fn delete(&mut self, path: &str) -> Result<()> {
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
                    if le(value, 20, 4)? != 0x20 || le(value, 28, 1)? != 0 {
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
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        let mut drecord = self.entry_record(parent)?;
        if directory < mirrored || find_in_record(&drecord, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(NO);
        }
        let mut updates = Vec::new();

        // 1. the directory entries (leaf entries only)
        let mut found = 0;
        let root = find_in_record(&drecord, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let root_at = root.as_ptr() as usize - drecord.as_ptr() as usize;
        let value_at = root_at + le(root, 0x14, 2)? as usize;
        let mut entries = Vec::new();
        Self::matches(drecord.get(value_at + 16..).ok_or(DAMAGED)?, value_at + 16, number, &mut entries)?;
        if !entries.is_empty() {
            found += entries.len();
            entries.sort_unstable_by(|a, b| b.cmp(a));
            let mut removed = 0;
            for &entry in &entries {
                let length = le(&drecord, entry + 8, 2)? as usize;
                if drecord.get(entry + 12).is_none_or(|f| f & 1 != 0) {
                    return Err(NO);
                }
                drecord.drain(entry..entry + length);
                removed += length;
            }
            drecord.resize(self.record_size, 0);
            let drop = |d: &mut Vec<u8>, at: usize, width: usize| -> Result<()> {
                let v = le(d, at, width)?.checked_sub(removed as u64).ok_or(DAMAGED)?;
                d[at..at + width].copy_from_slice(&v.to_le_bytes()[..width]);
                Ok(())
            };
            for (at, width) in
                [(root_at + 4, 4), (root_at + 0x10, 4), (value_at + 20, 4), (value_at + 24, 4), (0x18, 4)]
            {
                drop(&mut drecord, at, width)?;
            }
            protect(&mut drecord)?;
            updates.push(Update {
                runs: self.mft.clone(),
                offset: directory * self.record_size as u64,
                data: drecord,
                protect: false,
            });
        }
        if let Some(alloc) = self.attr(directory, AT_INDEX_ALLOC, "$I30")? {
            let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or(DAMAGED)?;
            let block_size = le(&root.value, 8, 4)?;
            let used = self.attr(directory, AT_BITMAP, "$I30")?.ok_or(DAMAGED)?;
            if !(512..=65536).contains(&block_size)
                || !block_size.is_power_of_two()
                || alloc.resident
                || alloc.size > 64 << 20
                || used.size > 1 << 16
            {
                return Err(DAMAGED);
            }
            let mut flags = alloc::vec![0; used.size as usize];
            self.read_attr(&used, 0, &mut flags)?;
            for i in 0..alloc.size / block_size {
                if flags.get(i as usize / 8).is_none_or(|b| b >> (i % 8) & 1 == 0) {
                    continue;
                }
                let mut block = alloc::vec![0; block_size as usize];
                self.read_attr(&alloc, i * block_size, &mut block)?;
                fixup(&mut block, b"INDX")?;
                let mut at = Vec::new();
                Self::matches(&block[0x18..], 0x18, number, &mut at)?;
                if at.is_empty() {
                    continue;
                }
                found += at.len();
                at.sort_unstable_by(|a, b| b.cmp(a));
                let mut removed = 0;
                for &entry in &at {
                    let length = le(&block, entry + 8, 2)? as usize;
                    if block.get(entry + 12).is_none_or(|f| f & 1 != 0) {
                        return Err(NO);
                    }
                    block.drain(entry..entry + length);
                    removed += length;
                }
                block.resize(block_size as usize, 0);
                let total = le(&block, 0x1C, 4)?.checked_sub(removed as u64).ok_or(DAMAGED)?;
                block[0x1C..0x20].copy_from_slice(&(total as u32).to_le_bytes());
                protect(&mut block)?;
                updates.push(Update { runs: alloc.runs.clone(), offset: i * block_size, data: block, protect: false });
            }
        }
        if found != names {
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

        // the directory entry goes first: a file nobody can find does no harm
        for update in updates {
            self.write_runs(&update.runs, update.offset, &update.data)?;
            self.volume.flush()?;
        }
        Ok(())
    }
}
