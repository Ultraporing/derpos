//! Creating files and folders.

use super::*;
use index::Tree;

pub(super) const BAD_NAME: &str = "NTFS: this file name cannot be created";

/// The UTF-16 of a name that Windows accepts.
pub(super) fn valid_name(name: &str) -> Result<Vec<u16>> {
    let wide = units(name);
    if name.is_empty()
        || wide.len() > 255
        || name.starts_with('$')
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| c < ' ' || "\\/:*?\"<>|".contains(c))
    {
        return Err(BAD_NAME);
    }
    Ok(wide)
}

impl Ntfs {
    /// The volume's case table.
    pub(super) fn upcase(&self) -> Result<Vec<u16>> {
        let table = self.attr(REC_UPCASE, AT_DATA, "")?.ok_or(DAMAGED)?;
        if table.resident || table.size != 131072 {
            return Err(DAMAGED);
        }
        let mut bytes = alloc::vec![0; 131072];
        self.read_attr(&table, 0, &mut bytes)?;
        Ok(bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }

    /// The new record for a file: header and attributes.
    pub(super) fn new_record(&self, number: u64, sequence: u16, attrs: &[Vec<u8>]) -> Result<Vec<u8>> {
        let count = self.record_size / 512 + 1;
        let first = align8(0x30 + 2 * count);
        let mut r = alloc::vec![0; self.record_size];
        r[0..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
        r[6..8].copy_from_slice(&(count as u16).to_le_bytes());
        r[0x10..0x12].copy_from_slice(&sequence.to_le_bytes());
        r[0x12] = 1; // one hard link
        r[0x14..0x16].copy_from_slice(&(first as u16).to_le_bytes());
        r[0x16] = 1; // in use
        r[0x1C..0x20].copy_from_slice(&(self.record_size as u32).to_le_bytes());
        r[0x28..0x2A].copy_from_slice(&(attrs.len() as u16).to_le_bytes());
        r[0x2C..0x30].copy_from_slice(&(number as u32).to_le_bytes());
        r[0x30] = 1; // update sequence number, advanced by `protect`
        let mut at = first;
        for a in attrs {
            r.get_mut(at..at + a.len()).ok_or("NTFS: no room in the file record")?.copy_from_slice(a);
            at += a.len();
        }
        r.get_mut(at..at + 8).ok_or("NTFS: no room in the file record")?[..4].copy_from_slice(&[0xFF; 4]);
        r[0x18..0x1C].copy_from_slice(&((at + 8) as u32).to_le_bytes());
        Ok(r)
    }

    /// Creates a file. Everything is prepared before the first write.
    pub(super) fn create(&mut self, path: &str, data: &[u8], directory: bool) -> Result<()> {
        let (parent, name) = path.rsplit_once('/').ok_or(BAD_NAME)?;
        let wide = valid_name(name)?;
        let (parent_number, drecord) = self.lookup(parent)?;
        if le(&drecord, 0x16, 2)? & REC_IS_DIR == 0 {
            return Err("not a directory");
        }
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        if parent_number < mirrored || find_in_record(&drecord, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err("NTFS: files cannot be created in this directory yet");
        }
        // the case table decides how names are ordered
        let upcase = self.upcase()?;

        // a free file record, the MFT grows if there is none
        if self.free_record()?.is_none() {
            self.grow_mft()?;
        }
        let number = self.free_record()?.ok_or("NTFS: no free file record")?;
        let mft_bits = self.attr(0, AT_BITMAP, "")?.ok_or(DAMAGED)?;
        if mft_bits.resident || mft_bits.size > 8 << 20 {
            return Err("NTFS: cannot use the MFT bitmap");
        }
        let mut bits = alloc::vec![0; mft_bits.size as usize];
        self.read_attr(&mft_bits, 0, &mut bits)?;
        bits[number as usize / 8] |= 1 << (number % 8);
        let mut updates = alloc::vec![bit_update(&mft_bits, &bits, number as usize / 8, number as usize / 8)];
        // reusing a record: the sequence number moves on
        let mut old = alloc::vec![0; self.record_size];
        self.read_runs(&self.mft, number * self.record_size as u64, &mut old)?;
        let sequence = if &old[..4] == b"FILE" { le(&old, 0x10, 2)? as u16 } else { 0 };
        let sequence = match sequence.wrapping_add(1) {
            0 => 1,
            n => n,
        };

        // times, and the security id of the directory
        let now = (clock::unix_time() + 11_644_473_600) * 10_000_000;
        let si = find_in_record(&drecord, AT_STANDARD_INFO, "", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let si_len = if le(si, 0x10, 4)? >= 0x48 { 0x48 } else { 0x30 };
        let mut info = alloc::vec![0; si_len];
        for i in 0..4 {
            info[i * 8..i * 8 + 8].copy_from_slice(&now.to_le_bytes());
        }
        info[0x20] = 0x20; // archive
        if directory {
            info[0x20..0x24].copy_from_slice(&0x1000_0000u32.to_le_bytes()); // has a $I30 index
        }
        if si_len == 0x48 {
            let source = get(si, le(si, 0x14, 2)? as usize, 0x48)?;
            info[0x34..0x38].copy_from_slice(&source[0x34..0x38]); // security id
        }

        // where the content goes
        let size = data.len() as u64;
        let name_attr_len = align8(0x18 + 0x42 + 2 * wide.len());
        let first = align8(0x30 + 2 * (self.record_size / 512 + 1));
        let room = self.record_size - first - (0x18 + si_len).next_multiple_of(8) - name_attr_len - 8;
        let resident = directory || 0x18 + data.len() <= room;
        let (clusters, mut runs) = (size.div_ceil(self.cluster), Vec::new());
        let mut stored = None;
        if !resident {
            let (pieces, update) = self.allocate(clusters, 0)?;
            let mut vcn = 0;
            for (lcn, len) in pieces {
                runs.push(Run { vcn, len, lcn });
                vcn += len;
            }
            updates.push(update);
            let mut padded = data.to_vec();
            padded.resize((clusters * self.cluster) as usize, 0);
            stored = Some(padded);
            if 0x40 + encode_runs(&runs).len() > room {
                return Err("NTFS: no room in the file record");
            }
        }
        let allocated = if resident { 0 } else { clusters * self.cluster };

        // $FILE_NAME, as the record and the index both hold it
        let mut key = alloc::vec![0; 0x42 + 2 * wide.len()];
        key[0..6].copy_from_slice(&parent_number.to_le_bytes()[..6]);
        key[6..8].copy_from_slice(&(le(&drecord, 0x10, 2)? as u16).to_le_bytes());
        for i in 0..4 {
            key[8 + i * 8..16 + i * 8].copy_from_slice(&now.to_le_bytes());
        }
        key[0x28..0x30].copy_from_slice(&allocated.to_le_bytes());
        key[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        key[0x38..0x3C].copy_from_slice(&(if directory { 0x1000_0000u32 } else { 0x20 }).to_le_bytes());
        key[0x40] = wide.len() as u8;
        key[0x41] = 0; // POSIX namespace: any name
        for (i, unit) in wide.iter().enumerate() {
            key[0x42 + 2 * i..0x44 + 2 * i].copy_from_slice(&unit.to_le_bytes());
        }
        let content = if directory {
            // an empty index, in the same block size as its parent's
            let template = find_in_record(&drecord, AT_INDEX_ROOT, "$I30", None).ok_or(DAMAGED)?;
            let template = get(template, le(template, 0x14, 2)? as usize + 8, 5)?;
            let mut a = alloc::vec![0; 0x50];
            a[0..4].copy_from_slice(&AT_INDEX_ROOT.to_le_bytes());
            a[4] = 0x50;
            a[9] = 4; // the name $I30
            a[0x0A] = 0x18;
            a[0x0E] = 2;
            a[0x10] = 0x30; // value length
            a[0x14] = 0x20;
            for (i, c) in "$I30".encode_utf16().enumerate() {
                a[0x18 + 2 * i..0x1A + 2 * i].copy_from_slice(&c.to_le_bytes());
            }
            let v = &mut a[0x20..];
            v[0..4].copy_from_slice(&AT_FILE_NAME.to_le_bytes());
            v[4] = 1; // collation: file names
            v[8..13].copy_from_slice(template);
            v[16] = 0x10; // entries start
            v[20] = 0x20; // index length
            v[24] = 0x20; // allocated
            v[40] = 0x10; // the end entry
            v[44] = 2;
            a
        } else if resident {
            resident_attr(AT_DATA, 2, data, false)
        } else {
            nonresident_attr(2, &encode_runs(&runs), clusters, allocated, size)
        };
        let attrs =
            [resident_attr(AT_STANDARD_INFO, 0, &info, false), resident_attr(AT_FILE_NAME, 1, &key, true), content];
        let mut record = self.new_record(number, sequence, &attrs)?;
        if directory {
            record[0x16] |= 2;
        }
        protect(&mut record)?;
        updates.push(Update {
            runs: self.mft.clone(),
            offset: number * self.record_size as u64,
            data: record,
            protect: false,
        });

        // the directory entry
        let mut entry = alloc::vec![0; align8(16 + key.len())];
        entry[0..6].copy_from_slice(&number.to_le_bytes()[..6]);
        entry[6..8].copy_from_slice(&sequence.to_le_bytes());
        let length = entry.len() as u16;
        entry[8..10].copy_from_slice(&length.to_le_bytes());
        entry[10..12].copy_from_slice(&(key.len() as u16).to_le_bytes());
        entry[16..16 + key.len()].copy_from_slice(&key);
        // the directory index, which grows if it has no room (its new clusters are not the file's)
        let taken: Vec<(u64, u64)> = runs.iter().map(|r| (r.lcn, r.len)).collect();
        let mut tree = Tree::open(self, parent_number, &drecord, &upcase, &taken)?;
        tree.insert(&wide, entry)?;
        updates.extend(tree.emit()?);

        // data first, then the bookkeeping that makes it visible
        if let Some(padded) = stored {
            self.write_runs(&runs, 0, &padded)?;
            self.volume.flush()?;
        }
        self.commit(updates)
    }

    /// A file record that the MFT bitmap says is free.
    fn free_record(&self) -> Result<Option<u64>> {
        let bitmap = self.attr(0, AT_BITMAP, "")?.ok_or(DAMAGED)?;
        if bitmap.resident || bitmap.size > 8 << 20 {
            return Err("NTFS: cannot use the MFT bitmap");
        }
        let mut bits = alloc::vec![0; bitmap.size as usize];
        self.read_attr(&bitmap, 0, &mut bits)?;
        Ok((24..self.mft_records.min(bits.len() as u64 * 8)).find(|&n| bits[n as usize / 8] >> (n % 8) & 1 == 0))
    }
}
