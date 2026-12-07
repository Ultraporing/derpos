//! Overwriting and resizing the content of a file.

use super::*;

impl Ntfs {
    /// Writes the new content of a file's unnamed $DATA attribute in place of the old one: the attribute, the record
    /// and the copies of the size in the directory index. Nothing is written yet.
    pub(super) fn replace_data(
        &self,
        number: u64,
        record: &[u8],
        new: Vec<u8>,
        size: u64,
        alloc_size: u64,
    ) -> Result<Vec<Update>> {
        const HARD: &str = "NTFS: this file's size cannot be changed yet";
        let mut updates = self.index_sizes(number, record, size, alloc_size)?;
        let mut record = record.to_vec();
        let a = find_in_record(&record, AT_DATA, "", None).ok_or(HARD)?;
        if a[9] != 0 {
            return Err(HARD);
        }
        let (data_at, old_len, id) = (a.as_ptr() as usize - record.as_ptr() as usize, a.len(), [a[0x0E], a[0x0F]]);
        let used = le(&record, 0x18, 4)? as usize;
        let mut new = new;
        new[0x0E..0x10].copy_from_slice(&id);
        let new_used = used - old_len + new.len();
        if new_used > le(&record, 0x1C, 4)? as usize || data_at + old_len > used {
            return Err("NTFS: no room in the file record");
        }
        let tail = record[data_at + old_len..used].to_vec();
        record.truncate(data_at);
        record.extend_from_slice(&new);
        record.extend_from_slice(&tail);
        record.resize(self.record_size, 0);
        record[0x18..0x1C].copy_from_slice(&(new_used as u32).to_le_bytes());
        protect(&mut record)?;
        for update in updates.iter_mut().filter(|u| u.protect) {
            protect(&mut update.data)?;
        }
        updates.push(Update {
            runs: self.mft.clone(),
            offset: number * self.record_size as u64,
            data: record,
            protect: false,
        });
        Ok(updates)
    }

    /// Writes the bytes `lo..hi` of a stream: `data` lands at `offset`, the rest is zero, except that the head of the
    /// first sector keeps what `old` holds below `keep`. Works in pieces, so a long gap needs no memory.
    pub(super) fn fill(
        &self,
        runs: &[Run],
        old: &Attr,
        keep: u64,
        (lo, hi): (u64, u64),
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        let end = offset + data.len() as u64;
        let mut at = lo & !511;
        while at < hi {
            let to = (at + (256 << 10)).min(hi);
            let mut buf = alloc::vec![0u8; (to - at) as usize];
            let upto = to.min(keep).min(old.size);
            if at < upto {
                self.read_attr(old, at, &mut buf[..(upto - at) as usize])?;
            }
            let (s, e) = (at.max(offset), to.min(end));
            if s < e {
                buf[(s - at) as usize..(e - at) as usize]
                    .copy_from_slice(&data[(s - offset) as usize..(e - offset) as usize]);
            }
            self.write_runs(runs, at, &buf)?;
            at = to;
        }
        Ok(())
    }

    /// The common part of `write_at` and `set_len`: writes `data` at `offset` and/or sets the length (`len`),
    /// growing the file with zeros as needed. Everything is planned before the first write.
    pub(super) fn modify(&mut self, path: &str, offset: u64, data: &[u8], len: Option<u64>) -> Result<()> {
        const ONLY: &str = "NTFS: only an existing file can be changed";
        if !self.writable {
            return Err("read-only filesystem");
        }
        let (number, record) = self.lookup(path)?;
        if number < 24 || le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Err(ONLY);
        }
        self.check_special(number, &record)?;
        let a = self.attr(number, AT_DATA, "")?.ok_or("file has no data stream")?;
        if a.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0 || a.compression_unit != 0 {
            return Err(COMPRESSED);
        }
        let end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
        let target = len.unwrap_or(a.size.max(end));
        if target > 1 << 46 {
            return Err("file too large");
        }
        if data.is_empty() && target == a.size {
            return Ok(());
        }
        let grown = target > a.size;
        // the range that has to be written: new content, and zeros up to the new end
        let (mut lo, mut hi) = (u64::MAX, 0);
        if !data.is_empty() {
            (lo, hi) = (offset, end);
        }
        if grown {
            (lo, hi) = (lo.min(a.size), hi.max(target));
        }

        if a.resident {
            let used = le(&record, 0x18, 4)? as usize;
            let old_len = find_in_record(&record, AT_DATA, "", None).map_or(0, |x| x.len());
            if target < self.record_size as u64
                && used - old_len + align8(0x18 + target as usize) <= le(&record, 0x1C, 4)? as usize
            {
                // stays in the record
                let mut value = a.value.clone();
                value.resize(target as usize, 0);
                let (s, e) = (offset.min(target) as usize, end.min(target) as usize);
                value[s..e].copy_from_slice(&data[..e - s]);
                let updates =
                    self.replace_data(number, &record, resident_attr(AT_DATA, 2, &value, false), target, 0)?;
                for update in updates {
                    self.write_runs(&update.runs, update.offset, &update.data)?;
                }
                return self.volume.flush();
            }
            // it outgrows the record: the content moves to clusters of its own
            let clusters = target.div_ceil(self.cluster);
            let (pieces, bitmap) = self.allocate(clusters, 0)?;
            let (mut runs, mut vcn) = (Vec::new(), 0);
            for (lcn, len) in pieces {
                runs.push(Run { vcn, len, lcn });
                vcn += len;
            }
            let new = nonresident_attr(2, &encode_runs(&runs), clusters, clusters * self.cluster, target);
            let mut updates = self.replace_data(number, &record, new, target, clusters * self.cluster)?;
            updates.push(bitmap);
            // the whole stream is written: the old bytes, the new ones, zeros up to the end of the clusters
            self.fill(&runs, &a, a.size, (0, clusters * self.cluster), offset, data)?;
            self.volume.flush()?;
            for update in updates {
                self.write_runs(&update.runs, update.offset, &update.data)?;
            }
            return self.volume.flush();
        }

        if a.init != a.size {
            return Err("NTFS: partly initialized files cannot be written yet");
        }
        if a.runs.iter().any(|r| r.lcn == SPARSE) {
            return Err("NTFS: files with holes cannot be written yet");
        }
        let allocated = a.end_vcn.saturating_mul(self.cluster);
        let mut plan = if target > allocated {
            self.grow(&a, target)?
        } else {
            Plan { runs: a.runs.clone(), alloc: allocated, mapping: None, bitmap: None }
        };
        let updates = if target != a.size || plan.mapping.is_some() {
            self.resize(number, &record, target, &mut plan)?
        } else {
            Vec::new()
        };
        if lo < hi {
            if plan.mapping.is_some() {
                hi = hi.next_multiple_of(self.cluster); // new clusters are filled up with zeros
            }
            self.fill(&plan.runs, &a, lo, (lo, hi), offset, data)?;
            self.volume.flush()?;
        }
        for update in updates {
            self.write_runs(&update.runs, update.offset, &update.data)?;
        }
        self.volume.flush()
    }
}
