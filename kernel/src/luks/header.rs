//! The LUKS1 header ("LUKS On-Disk Format Specification" 1.2.3). It comes from a foreign disk: every field is
//! checked before it is used.

use alloc::vec::Vec;

pub const HEADER_BYTES: usize = 1024;
const MAGIC: &[u8; 6] = b"LUKS\xba\xbe";
const SLOT_ACTIVE: u32 = 0x00AC_71F3;
/// More than any computer sets today (about two seconds of work); a header asking for more would hang the machine.
pub const MAX_ITERATIONS: u32 = 20_000_000;
const MAX_STRIPES: u32 = 8000;
pub const DIGEST: usize = 20;

pub struct Slot {
    pub iterations: u32,
    pub salt: [u8; 32],
    /// first sector of the key material
    pub offset: u64,
    pub stripes: usize,
}

pub struct Header {
    pub key_bytes: usize,
    /// first sector of the encrypted data
    pub payload: u64,
    pub digest: [u8; DIGEST],
    pub digest_salt: [u8; 32],
    pub digest_iterations: u32,
    pub slots: Vec<Slot>,
}

fn number(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A zero padded name field.
fn name(b: &[u8]) -> &[u8] {
    b.split(|&c| c == 0).next().unwrap_or_default()
}

fn iterations(n: u32) -> Result<u32, &'static str> {
    if (1..=MAX_ITERATIONS).contains(&n) { Ok(n) } else { Err("LUKS: unreasonable iteration count") }
}

/// `sectors` is the size of the volume that holds the header.
pub fn parse(b: &[u8; HEADER_BYTES], sectors: u64) -> Result<Header, &'static str> {
    if &b[..6] != MAGIC {
        return Err("not a LUKS volume");
    }
    if b[6..8] != [0, 1] {
        return Err("LUKS2 is not supported yet (only LUKS1)");
    }
    if name(&b[8..40]) != b"aes" || name(&b[40..72]) != b"xts-plain64" {
        return Err("LUKS: only aes-xts-plain64 is supported");
    }
    if name(&b[72..104]) != b"sha256" {
        return Err("LUKS: only the hash sha256 is supported");
    }
    let key_bytes = number(b, 108) as usize;
    if !matches!(key_bytes, 32 | 64) {
        return Err("LUKS: unsupported key size");
    }
    let payload = u64::from(number(b, 104));
    if payload < 2 || payload >= sectors {
        return Err("LUKS: the data lies outside the volume");
    }
    let mut slots = Vec::new();
    for s in b[208..208 + 8 * 48].chunks_exact(48) {
        if number(s, 0) != SLOT_ACTIVE {
            continue;
        }
        let (offset, stripes) = (u64::from(number(s, 40)), number(s, 44));
        if !(1..=MAX_STRIPES).contains(&stripes) {
            return Err("LUKS: unreasonable number of stripes");
        }
        let length = (key_bytes * stripes as usize).div_ceil(512) as u64;
        // after the header, before the data
        if offset < 2 || offset + length > payload {
            return Err("LUKS: key material outside the header area");
        }
        let mut salt = [0; 32];
        salt.copy_from_slice(&s[8..40]);
        slots.push(Slot { iterations: iterations(number(s, 4))?, salt, offset, stripes: stripes as usize });
    }
    if slots.is_empty() {
        return Err("LUKS: no key slot is in use");
    }
    let (mut digest, mut digest_salt) = ([0; DIGEST], [0; 32]);
    digest.copy_from_slice(&b[112..132]);
    digest_salt.copy_from_slice(&b[132..164]);
    Ok(Header { key_bytes, payload, digest, digest_salt, digest_iterations: iterations(number(b, 164))?, slots })
}

/// A good header is accepted; each of the dangerous changes is refused, and no damaged byte panics.
pub fn selftest() -> bool {
    let mut b = [0u8; HEADER_BYTES];
    b[..8].copy_from_slice(b"LUKS\xba\xbe\x00\x01");
    b[8..11].copy_from_slice(b"aes");
    b[40..51].copy_from_slice(b"xts-plain64");
    b[72..78].copy_from_slice(b"sha256");
    let put = |b: &mut [u8; HEADER_BYTES], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_be_bytes());
    for (at, v) in [(104, 4096), (108, 64), (164, 1000), (208, SLOT_ACTIVE), (212, 1000), (248, 8), (252, 4000)] {
        put(&mut b, at, v);
    }
    let good = parse(&b, 10_000).is_ok_and(|h| h.slots.len() == 1 && h.payload == 4096 && h.key_bytes == 64);
    let refused = [(104, 20_000), (108, 48), (164, 0), (212, u32::MAX), (248, 1), (248, 4000), (252, 1 << 30)]
        .iter()
        .all(|&(at, v)| {
            let mut bad = b;
            put(&mut bad, at, v);
            parse(&bad, 10_000).is_err()
        });
    for at in 0..HEADER_BYTES {
        let mut bad = b;
        bad[at] ^= 0xFF;
        let _ = parse(&bad, 10_000);
    }
    good && refused
}
