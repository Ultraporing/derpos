//! The attributes and INDX blocks of a grown index: $INDEX_ROOT, $INDEX_ALLOCATION, the $I30 bitmap, the blocks and
//! the directory's file record that holds them.

use super::*;

/// $INDEX_ROOT with these entries (the old attribute gives the header, name and id).
pub(super) fn root_attr(old: &[u8], entries: &[Vec<u8>]) -> Result<Vec<u8>> {
    let value_at = le(old, 0x14, 2)? as usize;
    let value = get(old, value_at, le(old, 0x10, 4)? as usize)?;
    let size = total(entries);
    let mut new = value.get(..16).ok_or(BAD)?.to_vec();
    new.extend_from_slice(&0x10u32.to_le_bytes());
    new.extend_from_slice(&((0x10 + size) as u32).to_le_bytes());
    new.extend_from_slice(&((0x10 + size) as u32).to_le_bytes());
    new.extend_from_slice(&(entries.iter().any(|e| child_of(e).is_some()) as u32).to_le_bytes());
    for e in entries {
        new.extend_from_slice(e);
    }
    let mut a = get(old, 0, value_at)?.to_vec();
    a.extend_from_slice(&new);
    a.resize(align8(a.len()), 0);
    let (length, value_length) = (a.len() as u32, new.len() as u32);
    a[4..8].copy_from_slice(&length.to_le_bytes());
    a[0x10..0x14].copy_from_slice(&value_length.to_le_bytes());
    Ok(a)
}

/// $INDEX_ALLOCATION for the runs of the blocks.
pub(super) fn alloc_attr(runs: &[Run], blocks: u64, block_size: u64, cluster: u64) -> Vec<u8> {
    let mapping = encode_runs(runs);
    let clusters: u64 = runs.iter().map(|r| r.len).sum();
    let mut a = alloc::vec![0; align8(0x48 + mapping.len())];
    a[0..4].copy_from_slice(&AT_INDEX_ALLOC.to_le_bytes());
    let length = a.len() as u32;
    a[4..8].copy_from_slice(&length.to_le_bytes());
    a[8] = 1;
    a[9] = 4;
    a[0x0A] = 0x40;
    a[0x18..0x20].copy_from_slice(&(clusters - 1).to_le_bytes());
    a[0x20] = 0x48;
    a[0x28..0x30].copy_from_slice(&(clusters * cluster).to_le_bytes());
    a[0x30..0x38].copy_from_slice(&(blocks * block_size).to_le_bytes());
    a[0x38..0x40].copy_from_slice(&(blocks * block_size).to_le_bytes());
    for (i, c) in "$I30".encode_utf16().enumerate() {
        a[0x40 + 2 * i..0x42 + 2 * i].copy_from_slice(&c.to_le_bytes());
    }
    a[0x48..0x48 + mapping.len()].copy_from_slice(&mapping);
    a
}

/// A resident $BITMAP named $I30.
pub(super) fn bitmap_attr(bits: &[u8]) -> Vec<u8> {
    let mut a = alloc::vec![0; align8(0x20 + bits.len())];
    a[0..4].copy_from_slice(&AT_BITMAP.to_le_bytes());
    let length = a.len() as u32;
    a[4..8].copy_from_slice(&length.to_le_bytes());
    a[9] = 4;
    a[0x0A] = 0x18;
    a[0x10..0x14].copy_from_slice(&(bits.len() as u32).to_le_bytes());
    a[0x14] = 0x20;
    for (i, c) in "$I30".encode_utf16().enumerate() {
        a[0x18 + 2 * i..0x1A + 2 * i].copy_from_slice(&c.to_le_bytes());
    }
    a[0x20..0x20 + bits.len()].copy_from_slice(bits);
    a
}

impl Ntfs {
    /// An INDX block with these entries; `old` is the block as it was, if there is one.
    pub(in super::super) fn build_block(
        &self,
        old: Option<&[u8]>,
        size: usize,
        vcn: u64,
        entries: &[Vec<u8>],
        children: bool,
    ) -> Result<Vec<u8>> {
        let first = first_entry(size);
        let mut b = match old {
            Some(o) => {
                if le(o, 0x18, 4)? as usize != first {
                    return Err("NTFS: unusual index block layout");
                }
                o.to_vec()
            }
            None => {
                let mut b = alloc::vec![0; size];
                b[..4].copy_from_slice(b"INDX");
                b[4..6].copy_from_slice(&0x28u16.to_le_bytes());
                b[6..8].copy_from_slice(&((size / 512 + 1) as u16).to_le_bytes());
                b
            }
        };
        let used = total(entries);
        if first + used > size - 0x18 {
            return Err("NTFS: index entries do not fit a block");
        }
        b[0x10..0x18].copy_from_slice(&vcn.to_le_bytes());
        b[0x18 + first..].fill(0);
        b[0x18..0x1C].copy_from_slice(&(first as u32).to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&((first + used) as u32).to_le_bytes());
        b[0x20..0x24].copy_from_slice(&((size - 0x18) as u32).to_le_bytes());
        b[0x24..0x28].copy_from_slice(&(children as u32).to_le_bytes());
        let mut at = 0x18 + first;
        for e in entries {
            b[at..at + e.len()].copy_from_slice(e);
            at += e.len();
        }
        protect(&mut b)?;
        Ok(b)
    }

    /// The directory's file record with the new index attributes.
    pub(in super::super) fn rebuild_record(
        &self,
        record: &[u8],
        root: Vec<u8>,
        alloc: Option<Vec<u8>>,
        bitmap: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let first = le(record, 0x14, 2)? as usize;
        let mut attrs: Vec<(u32, Vec<u8>)> = Vec::new();
        let (mut has_alloc, mut has_bitmap) = (false, false);
        let mut at = first;
        while let Some(a) = attr_at(record, at) {
            let (kind, named) = (le(a, 0, 4)? as u32, utf16_is(attr_name(a)?, "$I30"));
            let replacement = match kind {
                AT_INDEX_ROOT if named => Some(root.clone()),
                AT_INDEX_ALLOC if named => {
                    has_alloc = true;
                    alloc.clone()
                }
                AT_BITMAP if named => {
                    has_bitmap = true;
                    bitmap.clone()
                }
                _ => None,
            };
            match replacement {
                Some(mut r) => {
                    r[0x0E..0x10].copy_from_slice(&a[0x0E..0x10]); // keeps the attribute id
                    attrs.push((kind, r));
                }
                None => attrs.push((kind, a.to_vec())),
            }
            at += a.len();
        }
        let mut next_id = le(record, 0x28, 2)? as u16;
        for (kind, new, present) in [(AT_INDEX_ALLOC, &alloc, has_alloc), (AT_BITMAP, &bitmap, has_bitmap)] {
            let Some(new) = new.as_ref().filter(|_| !present) else { continue };
            let mut new = new.clone();
            new[0x0E..0x10].copy_from_slice(&next_id.to_le_bytes());
            next_id = next_id.wrapping_add(1);
            let position = attrs.iter().position(|(k, _)| *k > kind).unwrap_or(attrs.len());
            attrs.insert(position, (kind, new));
        }
        let used = first + attrs.iter().map(|(_, a)| a.len()).sum::<usize>() + 8;
        if used > le(record, 0x1C, 4)? as usize || used > self.record_size {
            return Err("NTFS: no room in the directory's file record for the grown index");
        }
        let mut out = get(record, 0, first)?.to_vec();
        for (_, a) in &attrs {
            out.extend_from_slice(a);
        }
        out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        out.resize(self.record_size, 0);
        out[0x18..0x1C].copy_from_slice(&(used as u32).to_le_bytes());
        out[0x28..0x2A].copy_from_slice(&next_id.to_le_bytes());
        protect(&mut out)?;
        Ok(out)
    }
}
