//! Growing the MFT when it has no free file record: the $MFT's $DATA gets clusters with formatted, unused records,
//! its $BITMAP gets bits for them, and record 0 (also in $MFTMirr) the new runlists and sizes.

use super::*;

const NO: &str = "NTFS: the MFT cannot grow on this volume";

/// Records added at least at once.
const STEP: u64 = 16;

/// The non-resident attribute `a` with new runs and sizes.
fn with_runs(a: &[u8], runs: &[Run], alloc: u64, size: u64) -> Result<Vec<u8>> {
    let at = le(a, 0x20, 2)? as usize;
    if a[8] == 0 || at < 0x40 || le(a, 0x10, 8)? != 0 || le(a, 0x22, 2)? != 0 || le(a, 0x0C, 2)? != 0 {
        return Err(NO);
    }
    let mut new = get(a, 0, at)?.to_vec();
    new.extend_from_slice(&encode_runs(runs));
    new.resize(align8(new.len()), 0);
    let length = new.len() as u32;
    new[4..8].copy_from_slice(&length.to_le_bytes());
    let last = runs.last().map_or(0, |r| r.vcn + r.len);
    put(&mut new, 0x18, last.checked_sub(1).ok_or(NO)?)?;
    put(&mut new, 0x28, alloc)?;
    put(&mut new, 0x30, size)?;
    put(&mut new, 0x38, size)?;
    Ok(new)
}

fn append(runs: &mut Vec<Run>, mut vcn: u64, pieces: &[(u64, u64)]) {
    for &(lcn, len) in pieces {
        match runs.last_mut() {
            Some(r) if r.lcn != SPARSE && r.lcn + r.len == lcn => r.len += len,
            _ => runs.push(Run { vcn, len, lcn }),
        }
        vcn += len;
    }
}

/// An unused file record, as a freshly formatted volume has them.
fn empty_record(size: usize, number: u64) -> Result<Vec<u8>> {
    let count = size / 512 + 1;
    let first = align8(0x30 + 2 * count);
    let mut r = alloc::vec![0; size];
    r[0..4].copy_from_slice(b"FILE");
    r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
    r[6..8].copy_from_slice(&(count as u16).to_le_bytes());
    r[0x10] = 1; // sequence number
    r[0x14..0x16].copy_from_slice(&(first as u16).to_le_bytes());
    r[0x18..0x1C].copy_from_slice(&(first as u32 + 8).to_le_bytes());
    r[0x1C..0x20].copy_from_slice(&(size as u32).to_le_bytes());
    r[0x2C..0x30].copy_from_slice(&(number as u32).to_le_bytes());
    r[0x30] = 1;
    r.get_mut(first..first + 4).ok_or(NO)?.copy_from_slice(&[0xFF; 4]);
    protect(&mut r)?;
    Ok(r)
}

impl Ntfs {
    /// Adds free file records. Everything is planned before the first write.
    pub(super) fn grow_mft(&mut self) -> Result<()> {
        let record = self.record(0)?;
        if find_in_record(&record, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(NO);
        }
        let data = self.attr(0, AT_DATA, "")?.ok_or(DAMAGED)?;
        let bitmap = self.attr(0, AT_BITMAP, "")?.ok_or(DAMAGED)?;
        let rs = self.record_size as u64;
        if data.resident
            || bitmap.resident
            || data.init != data.size
            || data.size % rs != 0
            || data.size / rs != self.mft_records
            || data.runs.iter().chain(&bitmap.runs).any(|r| r.lcn == SPARSE)
            || bitmap.size > 8 << 20
            || bitmap.init != bitmap.size
        {
            return Err(NO);
        }
        let per = (self.cluster / rs).max(1);
        let records = self.mft_records.checked_add(STEP.max(per).next_multiple_of(per)).ok_or(NO)?;
        if records > 1 << 26 {
            return Err(NO);
        }
        let size = records * rs;
        let mut updates = Vec::new();

        // clusters for the records
        let mut runs = data.runs.clone();
        let need = size.div_ceil(self.cluster).saturating_sub(data.end_vcn);
        let mut taken = Vec::new();
        if need != 0 {
            let near = runs.last().map_or(0, |r| r.lcn + r.len);
            let (pieces, update) = self.allocate(need, near)?;
            append(&mut runs, data.end_vcn, &pieces);
            taken = pieces;
            updates.push(update);
        }
        let data_alloc = runs.last().map_or(0, |r| r.vcn + r.len) * self.cluster;

        // bits for them
        let bytes = align8(records.div_ceil(8) as usize) as u64;
        let bytes = bytes.max(bitmap.size);
        let mut bit_runs = bitmap.runs.clone();
        if bytes > bitmap.end_vcn * self.cluster {
            let near = bit_runs.last().map_or(0, |r| r.lcn + r.len);
            let need = bytes.div_ceil(self.cluster) - bitmap.end_vcn;
            let (pieces, update) = self.allocate_avoiding(need, near, &taken)?;
            append(&mut bit_runs, bitmap.end_vcn, &pieces);
            updates.push(update);
        }
        let bit_alloc = bit_runs.last().map_or(0, |r| r.vcn + r.len) * self.cluster;
        let mut bits = alloc::vec![0; bitmap.size as usize];
        self.read_attr(&bitmap, 0, &mut bits)?;
        bits.resize(bytes as usize, 0);

        // record 0 with the longer $DATA and $BITMAP
        let first = le(&record, 0x14, 2)? as usize;
        let mut out = get(&record, 0, first)?.to_vec();
        let (mut at, mut changed) = (first, 0);
        while let Some(a) = attr_at(&record, at) {
            match (le(a, 0, 4)? as u32, a[9]) {
                (AT_DATA, 0) => (out.extend(with_runs(a, &runs, data_alloc, size)?), changed += 1).0,
                (AT_BITMAP, 0) => (out.extend(with_runs(a, &bit_runs, bit_alloc, bytes)?), changed += 1).0,
                _ => out.extend_from_slice(a),
            }
            at += a.len();
        }
        out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        let used = out.len();
        if changed != 2 || used > le(&record, 0x1C, 4)? as usize || used > self.record_size {
            return Err("NTFS: no room in the $MFT's own record, the MFT cannot grow");
        }
        out.resize(self.record_size, 0);
        out[0x18..0x1C].copy_from_slice(&(used as u32).to_le_bytes());
        protect(&mut out)?;

        let mut empty = Vec::new();
        for number in self.mft_records..records {
            empty.extend(empty_record(self.record_size, number)?);
        }
        updates.push(Update { runs: runs.clone(), offset: self.mft_records * rs, data: empty, protect: false });
        updates.push(Update { runs: bit_runs, offset: 0, data: bits, protect: false });
        updates.extend(self.mirrored_updates(0, out)?);
        self.commit(updates)?;
        self.mft = runs;
        self.mft_records = records;
        Ok(())
    }
}
