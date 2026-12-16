//! Cluster allocation from $Bitmap.

use super::*;

impl Ntfs {
    /// Takes `need` free clusters from $Bitmap, starting the search at `near`, in
    /// at most four pieces. Returns the pieces and the write for the bitmap.
    pub(super) fn allocate(&self, need: u64, near: u64) -> Result<(Vec<(u64, u64)>, Update)> {
        self.allocate_avoiding(need, near, &[])
    }

    /// Like `allocate`, but never takes the clusters in `avoid` (taken by a change that is planned and not yet written).
    pub(super) fn allocate_avoiding(
        &self,
        mut need: u64,
        near: u64,
        avoid: &[(u64, u64)],
    ) -> Result<(Vec<(u64, u64)>, Update)> {
        const ROOM: &str = "NTFS: not enough free space, or too fragmented";
        let bitmap = self.attr(REC_BITMAP, AT_DATA, "")?.ok_or(DAMAGED)?;
        if bitmap.resident
            || bitmap.size > 16 << 20
            || bitmap.size * 8 < self.clusters
            || bitmap.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0
        {
            return Err("NTFS: cannot use this volume's cluster bitmap");
        }
        let mut bits = alloc::vec![0; bitmap.size as usize];
        self.read_attr(&bitmap, 0, &mut bits)?;
        for &(start, len) in avoid {
            for cluster in start..(start + len).min(self.clusters) {
                bits[cluster as usize / 8] |= 1 << (cluster % 8);
            }
        }
        let near = near.min(self.clusters);
        let mut pieces: Vec<(u64, u64)> = Vec::new();
        let (mut low, mut high) = (usize::MAX, 0);
        for cluster in (near..self.clusters).chain(0..near) {
            if need == 0 {
                break;
            }
            let (byte, bit) = (cluster as usize / 8, cluster % 8);
            if bits[byte] >> bit & 1 != 0 {
                continue;
            }
            bits[byte] |= 1 << bit;
            (low, high) = (low.min(byte), high.max(byte));
            need -= 1;
            let pieces_now = pieces.len();
            match pieces.last_mut() {
                Some(p) if p.0 + p.1 == cluster => p.1 += 1,
                _ if pieces_now == 4 => return Err(ROOM),
                _ => pieces.push((cluster, 1)),
            }
        }
        if need != 0 {
            return Err(ROOM);
        }
        Ok((pieces, bit_update(&bitmap, &bits, low, high)))
    }

    /// Gets free clusters for a file that grows to `size`. Nothing is written.
    pub(super) fn grow(&self, a: &Attr, size: u64) -> Result<Plan> {
        let last = *a.runs.last().ok_or("NTFS: this file's size cannot be changed yet")?;
        let total = size.div_ceil(self.cluster);
        let need = total.checked_sub(a.end_vcn).ok_or(DAMAGED)?;
        // a file that ends in a hole has no cluster to continue from (its LCN is a marker, not a place)
        let near = if last.lcn == SPARSE { 0 } else { last.lcn.saturating_add(last.len) };
        let alloc = total.checked_mul(self.cluster).ok_or(DAMAGED)?;
        let (pieces, update) = self.allocate(need, near)?;
        let mut runs = a.runs.clone();
        let mut vcn = a.end_vcn;
        for (lcn, len) in pieces {
            match runs.last_mut() {
                Some(r) if r.lcn != SPARSE && r.lcn + r.len == lcn => r.len += len,
                _ => runs.push(Run { vcn, len, lcn }),
            }
            vcn += len;
        }
        let mapping = encode_runs(&runs);
        Ok(Plan { runs, alloc, mapping: Some(mapping), bitmap: Some(update) })
    }
}
