//! The LUKS2 binary header ("LUKS2 On-Disk Format Specification" 1.1): two copies, each a 4 KiB binary part and
//! the JSON metadata after it, with a SHA-256 over both. Both copies are read and checked; a valid one is used
//! (the newer if both are valid), so a damaged primary copy still opens. The bytes come from a foreign disk.

use super::json::{self, Value};
use crate::crypto::sha256::Sha256;
use crate::part::Volume;
use alloc::vec;
use alloc::vec::Vec;

const BINARY: usize = 4096;
/// The sizes a header (binary part and JSON) may have.
const SIZES: [u64; 9] = [16 << 10, 32 << 10, 64 << 10, 128 << 10, 256 << 10, 512 << 10, 1 << 20, 2 << 20, 4 << 20];
const CSUM: core::ops::Range<usize> = 448..512;

pub struct Header {
    /// bytes of one copy (binary part and JSON)
    pub size: u64,
    pub metadata: Value,
}

fn number(b: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(b[at..at + 8].try_into().unwrap_or_default())
}

/// The copy at `offset` if it is whole and its checksum is right: (sequence number, header).
fn copy(volume: &Volume, offset: u64) -> Option<(u64, Header)> {
    let mut first = [0u8; BINARY];
    volume.read(offset / 512, &mut first).ok()?;
    let magic: &[u8] = if offset == 0 { b"LUKS\xba\xbe" } else { b"SKUL\xba\xbe" };
    let size = number(&first, 8);
    if &first[..6] != magic || first[6..8] != [0, 2] || !SIZES.contains(&size) || number(&first, 256) != offset {
        return None;
    }
    // the secondary copy lies right after the primary, which has the same size
    if offset != 0 && size != offset {
        return None;
    }
    if first[72..104].split(|&c| c == 0).next() != Some(b"sha256") {
        return None;
    }
    if offset.checked_add(size)?.div_ceil(512) > volume.sectors {
        return None;
    }
    let mut all = vec![0u8; size as usize];
    volume.read(offset / 512, &mut all).ok()?;
    let stored: [u8; 32] = all[CSUM][..32].try_into().ok()?;
    if all[CSUM][32..].iter().any(|&c| c != 0) {
        return None;
    }
    all[CSUM].fill(0);
    let mut h = Sha256::new();
    h.update(&all);
    if h.finish().iter().zip(stored).fold(0, |d, (a, b)| d | (a ^ b)) != 0 {
        return None;
    }
    let metadata = json::parse(&all[BINARY..]).ok()?;
    let json_size = metadata.get("config").and_then(|c| c.need_big("json_size").ok());
    (json_size == Some(size - BINARY as u64)).then_some((number(&first, 16), Header { size, metadata }))
}

/// The newest valid copy of the header.
pub fn read(volume: &Volume) -> Result<Header, &'static str> {
    let primary = copy(volume, 0);
    // the secondary copy follows the primary; if the primary is damaged, its size is not known: try them all
    let secondary = match &primary {
        Some((_, h)) => copy(volume, h.size),
        None => SIZES.iter().find_map(|&at| copy(volume, at)),
    };
    let chosen: Vec<(u64, Header)> = primary.into_iter().chain(secondary).collect();
    chosen
        .into_iter()
        .reduce(|a, b| if b.0 > a.0 { b } else { a })
        .map(|(_, h)| h)
        .ok_or("LUKS2: both header copies are damaged (checksum, sizes or metadata)")
}

/// Is there a secondary copy (its magic) at one of the places it can be? For a volume whose primary is damaged.
pub fn has_secondary(volume: &Volume) -> bool {
    SIZES.iter().any(|&at| {
        let mut b = [0u8; 512];
        volume.read(at / 512, &mut b).is_ok() && &b[..8] == b"SKUL\xba\xbe\x00\x02"
    })
}
