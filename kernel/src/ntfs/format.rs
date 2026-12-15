//! On-disk value access and the encoders for attributes, runs and update sequences.

use super::*;

pub(super) fn get(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| b.get(at..end)).ok_or(DAMAGED)
}

/// Little-endian value of `len` <= 8 bytes.
pub(super) fn le(b: &[u8], at: usize, len: usize) -> Result<u64> {
    Ok(get(b, at, len)?.iter().rev().fold(0, |v, &x| v << 8 | x as u64))
}

pub(super) fn utf16_is(units: &[u8], name: &str) -> bool {
    units.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).eq(name.encode_utf16())
}

/// The attribute starting at `at`, validated, or None at the end.
pub(super) fn attr_at(record: &[u8], at: usize) -> Option<&[u8]> {
    let used = (le(record, 0x18, 4).ok()? as usize).min(record.len());
    let len = le(record, at + 4, 4).ok()? as usize;
    if le(record, at, 4).ok()? == 0xFFFF_FFFF || len < 0x18 || len % 8 != 0 || at + len > used {
        return None;
    }
    let a = &record[at..at + len];
    if a[8] != 0 && len < 0x40 {
        return None;
    }
    Some(a)
}

pub(super) fn attr_name(a: &[u8]) -> Result<&[u8]> {
    get(a, le(a, 0x0A, 2)? as usize, a[9] as usize * 2)
}

pub(super) fn find_in_record<'a>(record: &'a [u8], kind: u32, name: &str, id: Option<u64>) -> Option<&'a [u8]> {
    let mut at = le(record, 0x14, 2).ok()? as usize;
    while let Some(a) = attr_at(record, at) {
        if le(a, 0, 4) == Ok(kind as u64)
            && attr_name(a).is_ok_and(|n| utf16_is(n, name))
            && id.is_none_or(|id| le(a, 0x0E, 2) == Ok(id))
        {
            return Some(a);
        }
        at += a.len();
    }
    None
}

/// Checks the magic and applies the update sequence array (512-byte stride).
pub(super) fn fixup(b: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    let (offset, count) = (le(b, 4, 2)? as usize, le(b, 6, 2)? as usize);
    if &b[..4] != magic || count != b.len() / 512 + 1 || offset % 2 != 0 || offset < 8 || offset + 2 * count > 510 {
        return Err(DAMAGED);
    }
    let sequence = [b[offset], b[offset + 1]];
    for i in 1..count {
        let at = i * 512 - 2;
        if b[at..at + 2] != sequence {
            return Err(DAMAGED); // torn write
        }
        b.copy_within(offset + 2 * i..offset + 2 * i + 2, at);
    }
    Ok(())
}
/// The write that stores the bits `low..=high` (byte numbers) of a bitmap.
pub(super) fn bit_update(bitmap: &Attr, bits: &[u8], low: usize, high: usize) -> Update {
    // a bit number past the bitmap (damaged volume data) writes nothing instead of slicing out of range
    let end = high.saturating_add(1).min(bits.len());
    let first = (low & !511).min(end);
    Update { runs: bitmap.runs.clone(), offset: first as u64, data: bits[first..end].to_vec(), protect: false }
}

pub(super) fn units(name: &str) -> Vec<u16> {
    name.encode_utf16().collect()
}

/// Compares file names as NTFS orders directory indexes: by the upcased UTF-16.
pub(super) fn collate(a: &[u16], b: &[u16], upcase: &[u16]) -> core::cmp::Ordering {
    let up = |c: u16| upcase.get(c as usize).copied().unwrap_or(c);
    for (&x, &y) in a.iter().zip(b) {
        if up(x) != up(y) {
            return up(x).cmp(&up(y));
        }
    }
    a.len().cmp(&b.len())
}

pub(super) fn align8(n: usize) -> usize {
    n.next_multiple_of(8)
}

pub(super) fn resident_attr(kind: u32, id: u16, value: &[u8], indexed: bool) -> Vec<u8> {
    let mut a = alloc::vec![0; align8(0x18 + value.len())];
    a[0..4].copy_from_slice(&kind.to_le_bytes());
    let length = a.len() as u32;
    a[4..8].copy_from_slice(&length.to_le_bytes());
    a[0x0E..0x10].copy_from_slice(&id.to_le_bytes());
    a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[0x14] = 0x18;
    a[0x16] = indexed as u8;
    a[0x18..0x18 + value.len()].copy_from_slice(value);
    a
}

pub(super) fn nonresident_attr(id: u16, mapping: &[u8], clusters: u64, alloc: u64, size: u64) -> Vec<u8> {
    let mut a = alloc::vec![0; align8(0x40 + mapping.len())];
    a[0..4].copy_from_slice(&AT_DATA.to_le_bytes());
    let length = a.len() as u32;
    a[4..8].copy_from_slice(&length.to_le_bytes());
    a[8] = 1;
    a[0x0E..0x10].copy_from_slice(&id.to_le_bytes());
    a[0x18..0x20].copy_from_slice(&(clusters - 1).to_le_bytes());
    a[0x20] = 0x40;
    a[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
    a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
    a[0x38..0x40].copy_from_slice(&size.to_le_bytes());
    a[0x40..0x40 + mapping.len()].copy_from_slice(mapping);
    a
}

/// The mapping pairs array for `runs` (no holes).
pub(super) fn encode_runs(runs: &[Run]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut previous = 0i64;
    for run in runs {
        let mut length = run.len.to_le_bytes().to_vec();
        while length.len() > 1 && length.last() == Some(&0) {
            length.pop();
        }
        if length.last().is_some_and(|&b| b >= 0x80) {
            length.push(0); // the length is signed
        }
        let delta = run.lcn as i64 - previous;
        previous = run.lcn as i64;
        let mut offset = delta.to_le_bytes().to_vec();
        while offset.len() > 1
            && (offset[offset.len() - 1] == 0 && offset[offset.len() - 2] < 0x80
                || offset[offset.len() - 1] == 0xFF && offset[offset.len() - 2] >= 0x80)
        {
            offset.pop();
        }
        out.push((offset.len() as u8) << 4 | length.len() as u8);
        out.extend_from_slice(&length);
        out.extend_from_slice(&offset);
    }
    out.push(0);
    out
}

pub(super) fn put(b: &mut [u8], at: usize, value: u64) -> Result<()> {
    b.get_mut(at..at + 8).ok_or(DAMAGED)?.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// The reverse of `fixup`, with the next sequence number.
pub(super) fn protect(b: &mut [u8]) -> Result<()> {
    let (offset, count) = (le(b, 4, 2)? as usize, le(b, 6, 2)? as usize);
    if count != b.len() / 512 + 1 || offset % 2 != 0 || offset < 8 || offset + 2 * count > 510 {
        return Err(DAMAGED);
    }
    let next = match (le(b, offset, 2)? as u16).wrapping_add(1) {
        0 | 0xFFFF => 1,
        n => n,
    };
    let sequence = next.to_le_bytes();
    b[offset..offset + 2].copy_from_slice(&sequence);
    for i in 1..count {
        let at = i * 512 - 2;
        b.copy_within(at..at + 2, offset + 2 * i);
        b[at..at + 2].copy_from_slice(&sequence);
    }
    Ok(())
}
