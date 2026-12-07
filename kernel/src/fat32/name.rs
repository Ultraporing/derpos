//! Short and long (VFAT) name encoding.

use super::*;

pub(super) fn same_name(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

pub(super) fn checksum(name: &[u8]) -> u8 {
    name[..11].iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

pub(super) fn short_name(name: &str) -> Result<([u8; 11], u8)> {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return Err("name too long (8.3)");
    }
    let mut out = [b' '; 11];
    let mut flags = 0;
    for (part, offset, flag) in [(base, 0, 0x08), (ext, 8, 0x10)] {
        for (i, c) in part.bytes().enumerate() {
            if !(c.is_ascii_alphanumeric() || b"_-~".contains(&c)) {
                return Err("only 8.3 names (a-z 0-9 _ - ~) can be created");
            }
            out[offset + i] = c.to_ascii_uppercase();
        }
        if part.bytes().any(|c| c.is_ascii_lowercase()) && !part.bytes().any(|c| c.is_ascii_uppercase()) {
            flags |= flag;
        }
    }
    Ok((out, flags))
}

/// The 8.3 name of `leaf` if it is stored in a short entry alone, without losing
/// anything (case included); None if a long name is needed.
pub(super) fn plain_short(leaf: &str) -> Option<([u8; 11], u8)> {
    let (name, flags) = short_name(leaf).ok()?;
    let part = |bytes: &[u8], lower: bool| -> String {
        bytes
            .iter()
            .take_while(|&&b| b != b' ')
            .map(|&b| if lower { b.to_ascii_lowercase() } else { b } as char)
            .collect()
    };
    let mut shown = part(&name[..8], flags & 0x08 != 0);
    let ext = part(&name[8..], flags & 0x10 != 0);
    if !ext.is_empty() {
        shown.push('.');
        shown.push_str(&ext);
    }
    (shown == leaf).then_some((name, flags))
}

/// A long name must be valid for Windows too.
pub(super) fn check_long_name(leaf: &str) -> Result<()> {
    if leaf.is_empty() || leaf.encode_utf16().count() > 255 {
        return Err("name too long (255 characters at most)");
    }
    if leaf.chars().any(|c| c.is_control() || "\"*/:<>?\\|".contains(c))
        || leaf.ends_with('.')
        || leaf.ends_with(' ')
        || leaf.starts_with(' ')
    {
        return Err("this name is not allowed on FAT");
    }
    Ok(())
}

/// The short alias for a long name, like NEWFIL~1.TXT. `n` makes it unique.
pub(super) fn alias(leaf: &str, n: u32) -> [u8; 11] {
    let clean = |text: &str, limit: usize| -> Vec<u8> {
        text.chars()
            .filter(|&c| c != ' ' && c != '.')
            .map(|c| if c.is_ascii_alphanumeric() || "_-~$".contains(c) { c.to_ascii_uppercase() as u8 } else { b'_' })
            .take(limit)
            .collect()
    };
    let trimmed = leaf.trim_start_matches('.');
    let (base, ext) = match trimmed.rfind('.') {
        Some(dot) => (&trimmed[..dot], &trimmed[dot + 1..]),
        None => (trimmed, ""),
    };
    let tail = alloc::format!("~{n}");
    let mut base = clean(base, 8 - tail.len());
    if base.is_empty() {
        base.push(b'_');
    }
    base.extend_from_slice(tail.as_bytes());
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(&base);
    let ext = clean(ext, 3);
    out[8..8 + ext.len()].copy_from_slice(&ext);
    out
}

/// The long name entries for `leaf`, in the order they are stored (last part first).
pub(super) fn long_entries(leaf: &str, short: &[u8; 11]) -> Vec<[u8; 32]> {
    const POSITIONS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    let mut units: Vec<u16> = leaf.encode_utf16().collect();
    if units.len() % 13 != 0 {
        units.push(0);
    }
    while units.len() % 13 != 0 {
        units.push(0xFFFF);
    }
    let count = units.len() / 13;
    let sum = checksum(short);
    (0..count)
        .rev()
        .map(|k| {
            let mut raw = [0u8; 32];
            raw[0] = (k + 1) as u8 | if k + 1 == count { 0x40 } else { 0 };
            raw[11] = LONG_NAME;
            raw[13] = sum;
            for (i, &at) in POSITIONS.iter().enumerate() {
                wr16(&mut raw, at, units[k * 13 + i] as u32);
            }
            raw
        })
        .collect()
}

pub(super) fn make_entry(name: &[u8; 11], flags: u8, attr: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut raw = [0u8; 32];
    raw[..11].copy_from_slice(name);
    raw[11] = attr;
    raw[12] = flags;
    let stamp = crate::clock::dos_stamp();
    for at in [16, 18, 24] {
        wr16(&mut raw, at, stamp >> 16);
    }
    for at in [14, 22] {
        wr16(&mut raw, at, stamp & 0xFFFF);
    }
    wr16(&mut raw, 20, cluster >> 16);
    wr16(&mut raw, 26, cluster);
    wr32(&mut raw, 28, size);
    raw
}
