//! Size changes: stream writes and the matching MFT record and index updates.

use super::*;

impl Ntfs {
    /// Writes into the clusters of a stream, from a sector aligned `offset`;
    /// nothing is allocated.
    pub(super) fn write_runs(&self, runs: &[Run], offset: u64, data: &[u8]) -> Result<()> {
        if offset % 512 != 0 {
            return Err(DAMAGED);
        }
        // find every target before the first byte is written
        let mut pieces = Vec::new(); // (lba, sectors)
        let (mut position, mut left) = (offset, (data.len() as u64).div_ceil(512) * 512);
        for run in runs {
            let (start, end) = (run.vcn * self.cluster, (run.vcn + run.len) * self.cluster);
            if left == 0 || position >= end {
                continue;
            }
            if position < start || run.lcn == SPARSE || run.lcn == 0 || run.lcn + run.len > self.clusters {
                return Err(DAMAGED);
            }
            let n = left.min(end - position);
            pieces.push(((run.lcn * self.cluster + position - start) / 512, n / 512));
            (position, left) = (position + n, left - n);
        }
        if left != 0 {
            return Err(DAMAGED);
        }
        let (mut at, mut sector) = (0, [0u8; 512]);
        for (mut lba, mut sectors) in pieces {
            while sectors > 0 {
                let left = data.len() - at;
                let n = if left >= 512 {
                    let n = (left / 512).min(256).min(sectors as usize);
                    self.volume.write(lba, &data[at..at + n * 512])?;
                    at += n * 512;
                    n as u64
                } else {
                    // the rest of the last sector stays as it is
                    self.volume.read(lba, &mut sector)?;
                    sector[..left].copy_from_slice(&data[at..]);
                    self.volume.write(lba, &sector)?;
                    at = data.len();
                    1
                };
                (lba, sectors) = (lba + n, sectors - n);
            }
        }
        Ok(())
    }

    /// The offsets of the index entries for file `number` within an index node.
    pub(super) fn matches(node: &[u8], base: usize, number: u64, out: &mut Vec<usize>) -> Result<()> {
        let (mut at, total) = (le(node, 0, 4)? as usize, le(node, 4, 4)? as usize);
        if at < 16 || total > node.len() {
            return Err(DAMAGED);
        }
        loop {
            let header = get(&node[..total], at, 16)?;
            let (len, key_len, flags) = (le(header, 8, 2)? as usize, le(header, 10, 2)? as usize, header[12]);
            if flags & 2 != 0 {
                return Ok(());
            }
            if len < 16 || len % 8 != 0 {
                return Err(DAMAGED);
            }
            get(&node[..total], at, len)?;
            if le(header, 0, 8)? & REF_MASK == number {
                if key_len < 0x42 || key_len > len - 16 {
                    return Err(DAMAGED);
                }
                out.push(base + at);
            }
            at += len;
        }
    }

    /// Prepares the copies of the size of file `number` in its directory index. Nothing is written.
    pub(super) fn index_sizes(&self, number: u64, record: &[u8], size: u64, alloc_size: u64) -> Result<Vec<Update>> {
        const HARD: &str = "NTFS: this file's size cannot be changed yet";
        // records the mirror of the MFT covers would need a second write
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        if find_in_record(record, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(HARD);
        }
        let (mut at, mut parent, mut names) = (le(record, 0x14, 2)? as usize, None, 0);
        while let Some(a) = attr_at(record, at) {
            if le(a, 0, 4)? == AT_FILE_NAME as u64 {
                let directory = le(a, le(a, 0x14, 2)? as usize, 8)?;
                if a[8] != 0 || parent.is_some_and(|p| p != directory) {
                    return Err(HARD); // hard links in several directories
                }
                (parent, names) = (Some(directory), names + 1);
            }
            at += a.len();
        }
        let parent = parent.ok_or(DAMAGED)?;
        let directory = parent & REF_MASK;
        let mut directory_record = self.entry_record(parent)?;
        if directory < mirrored || find_in_record(&directory_record, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(HARD);
        }

        let mut updates = Vec::new();
        let mut found = 0;
        // entries in the directory's own record
        let root =
            find_in_record(&directory_record, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let node_at = root.as_ptr() as usize - directory_record.as_ptr() as usize + le(root, 0x14, 2)? as usize + 16;
        let mut at = Vec::new();
        Self::matches(directory_record.get(node_at..).ok_or(DAMAGED)?, node_at, number, &mut at)?;
        if !at.is_empty() {
            if directory < mirrored {
                return Err(HARD);
            }
            found += at.len();
            for entry in at {
                put(&mut directory_record, entry + 16 + 0x28, alloc_size)?;
                put(&mut directory_record, entry + 16 + 0x30, size)?;
            }
            let offset = directory * self.record_size as u64;
            updates.push(Update { runs: self.mft.clone(), offset, data: directory_record, protect: true });
        }
        // entries in index blocks that are in use
        if let Some(alloc) = self.attr(directory, AT_INDEX_ALLOC, "$I30")? {
            let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or(DAMAGED)?;
            let block_size = le(&root.value, 8, 4)?;
            let bitmap = self.attr(directory, AT_BITMAP, "$I30")?.ok_or(DAMAGED)?;
            if !(512..=65536).contains(&block_size)
                || !block_size.is_power_of_two()
                || alloc.resident
                || alloc.size > 64 << 20
                || bitmap.size > 1 << 16
            {
                return Err(DAMAGED);
            }
            let mut used = alloc::vec![0; bitmap.size as usize];
            self.read_attr(&bitmap, 0, &mut used)?;
            for i in 0..alloc.size / block_size {
                if used.get(i as usize / 8).is_none_or(|b| b >> (i % 8) & 1 == 0) {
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
                for entry in at {
                    put(&mut block, entry + 16 + 0x28, alloc_size)?;
                    put(&mut block, entry + 16 + 0x30, size)?;
                }
                updates.push(Update { runs: alloc.runs.clone(), offset: i * block_size, data: block, protect: true });
            }
        }
        if found != names {
            return Err("damaged NTFS directory index");
        }

        Ok(updates)
    }

    /// Prepares the metadata writes for a new size of file `number`: its record
    /// and the copies of the size in the directory index. Nothing is written.
    pub(super) fn resize(&self, number: u64, record: &[u8], size: u64, plan: &mut Plan) -> Result<Vec<Update>> {
        const HARD: &str = "NTFS: this file's size cannot be changed yet";
        let mut updates = self.index_sizes(number, record, size, plan.alloc)?;
        let mut record = record.to_vec();
        let a = find_in_record(&record, AT_DATA, "", None).filter(|a| a[8] != 0).ok_or(HARD)?;
        let data_at = a.as_ptr() as usize - record.as_ptr() as usize;
        if let Some(mapping) = plan.mapping.take() {
            // a new attribute with the longer runlist replaces the old one
            if le(a, 0x20, 2)? != 0x40 || a[9] != 0 {
                return Err(HARD);
            }
            let (old_len, used) = (le(a, 4, 4)? as usize, le(&record, 0x18, 4)? as usize);
            let mut new = a[..0x40].to_vec();
            new.extend_from_slice(&mapping);
            new.resize(new.len().next_multiple_of(8), 0);
            let new_used = used - old_len + new.len();
            if new_used > le(&record, 0x1C, 4)? as usize || data_at + old_len > used {
                return Err("NTFS: no room in the file record for more fragments");
            }
            put(&mut new, 0x18, plan.alloc / self.cluster - 1)?;
            let length = new.len() as u32;
            new[4..8].copy_from_slice(&length.to_le_bytes());
            let tail = record[data_at + old_len..used].to_vec();
            record.truncate(data_at);
            record.extend_from_slice(&new);
            record.extend_from_slice(&tail);
            record.resize(self.record_size, 0);
            record[0x18..0x1C].copy_from_slice(&(new_used as u32).to_le_bytes());
            put(&mut record, data_at + 0x28, plan.alloc)?;
        }
        put(&mut record, data_at + 0x30, size)?;
        put(&mut record, data_at + 0x38, size)?;
        updates.push(Update {
            runs: self.mft.clone(),
            offset: number * self.record_size as u64,
            data: record,
            protect: true,
        });
        for update in updates.iter_mut().filter(|u| u.protect) {
            protect(&mut update.data)?;
        }
        // clusters are marked before a record names them
        if let Some(bitmap) = plan.bitmap.take() {
            updates.insert(0, bitmap);
        }
        Ok(updates)
    }
}
