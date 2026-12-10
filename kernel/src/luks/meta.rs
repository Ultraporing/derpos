//! What DerpOS takes from the LUKS2 metadata, checked field by field. Only the plain layout that `cryptsetup
//! luksFormat --type luks2` writes is accepted: one `crypt` segment with aes-xts-plain64, `luks2` key slots
//! (aes-xts-plain64, anti-forensic split with sha256, KDF pbkdf2-sha256, argon2i or argon2id) and one pbkdf2-sha256
//! digest. Refused, from the CVE records: other ciphers, above all `cipher_null` (a volume that only looks
//! encrypted), integrity segments, more than one segment and anything about re-encryption (mandatory
//! requirements, `reencrypt` slots), and offsets or sizes whose sums overflow. Tokens are parsed but not used.

use super::json::{self, Value};
use crate::crypto::argon2::{Kind, Params};
use alloc::vec::Vec;

const CIPHER: &str = "aes-xts-plain64";
/// Like LUKS1: more than any computer sets today.
pub const MAX_ITERATIONS: u64 = 20_000_000;
const MAX_STRIPES: u64 = 8000;
/// cryptsetup's own limits: 4 GiB, and parallelism at most 4 by default (some more are allowed here).
const MAX_MEMORY_KIB: u64 = 4 << 20;
const MAX_LANES: u64 = 64;
const MAX_PASSES: u64 = 1000;
const MAX_SLOTS: usize = 32;

type R<T> = Result<T, &'static str>;

pub enum Kdf {
    Pbkdf2 { iterations: u32 },
    Argon2(Params),
}

pub struct Slot {
    pub key_bytes: usize,
    pub stripes: usize,
    /// bytes from the start of the volume
    pub area: u64,
    pub kdf: Kdf,
    pub salt: Vec<u8>,
    /// 0: never tried, 1: normal, 2: tried first
    pub priority: u64,
}

pub struct Segment {
    /// bytes from the start of the volume
    pub offset: u64,
    /// bytes, or None: to the end of the volume
    pub size: Option<u64>,
    pub sector: usize,
}

pub struct Digest {
    pub iterations: u32,
    pub salt: Vec<u8>,
    pub digest: Vec<u8>,
}

pub struct Metadata {
    pub segment: Segment,
    pub slots: Vec<Slot>,
    pub digest: Digest,
}

fn only(v: &Value, allowed: &[&str]) -> R<()> {
    let members = v.members().ok_or("LUKS2: the metadata has an unexpected form")?;
    if members.iter().all(|(k, _)| allowed.contains(&k.as_str())) {
        Ok(())
    } else {
        Err("LUKS2: the metadata has an unexpected field (a newer or unusual format)")
    }
}

fn limited(n: u64, low: u64, high: u64) -> R<u64> {
    if (low..=high).contains(&n) { Ok(n) } else { Err("LUKS2: a value in the metadata is out of range") }
}

fn salt(v: &Value) -> R<Vec<u8>> {
    let s = json::base64(v.need_text("salt")?).ok_or("LUKS2: a salt is not valid base64")?;
    if (1..=64).contains(&s.len()) { Ok(s) } else { Err("LUKS2: a salt has an unexpected length") }
}

/// An empty or absent list of flags (requirements and the like are refused).
fn no_flags(v: &Value, key: &str) -> R<()> {
    match v.get(key) {
        None => Ok(()),
        Some(f) if f.items().is_some_and(<[Value]>::is_empty) => Ok(()),
        _ => Err("LUKS2: the volume needs a feature DerpOS does not have (re-encryption, integrity or similar)"),
    }
}

fn kdf(v: &Value) -> R<Kdf> {
    match v.need_text("type")? {
        "pbkdf2" => {
            only(v, &["type", "hash", "iterations", "salt"])?;
            if v.need_text("hash")? != "sha256" {
                return Err("LUKS2: only the hash sha256 is supported");
            }
            Ok(Kdf::Pbkdf2 { iterations: limited(v.need_number("iterations")?, 1, MAX_ITERATIONS)? as u32 })
        }
        kind @ ("argon2i" | "argon2id") => {
            only(v, &["type", "time", "memory", "cpus", "salt"])?;
            let lanes = limited(v.need_number("cpus")?, 1, MAX_LANES)? as u32;
            Ok(Kdf::Argon2(Params {
                kind: if kind == "argon2i" { Kind::I } else { Kind::Id },
                time: limited(v.need_number("time")?, 1, MAX_PASSES)? as u32,
                memory: limited(v.need_number("memory")?, 8 * u64::from(lanes), MAX_MEMORY_KIB)? as u32,
                lanes,
            }))
        }
        _ => Err("LUKS2: unsupported key derivation"),
    }
}

/// `areas` is the keyslots area: bytes [start, end) of the volume.
fn slot(v: &Value, areas: (u64, u64)) -> R<Slot> {
    only(v, &["type", "key_size", "af", "area", "kdf", "priority"])?;
    if v.need_text("type")? != "luks2" {
        return Err("LUKS2: unsupported key slot (re-encryption or other)");
    }
    let key_bytes = v.need_number("key_size")?;
    let (af, area) = (v.need("af")?, v.need("area")?);
    only(af, &["type", "stripes", "hash"])?;
    only(area, &["type", "offset", "size", "encryption", "key_size"])?;
    if af.need_text("type")? != "luks1" || af.need_text("hash")? != "sha256" {
        return Err("LUKS2: only the anti-forensic split luks1 with sha256 is supported");
    }
    if area.need_text("type")? != "raw" || area.need_text("encryption")? != CIPHER {
        return Err("LUKS2: only aes-xts-plain64 is supported (no cipher_null)");
    }
    if !matches!(key_bytes, 32 | 64) || !matches!(area.need_number("key_size")?, 32 | 64) {
        return Err("LUKS2: unsupported key size");
    }
    let stripes = limited(af.need_number("stripes")?, 1, MAX_STRIPES)?;
    let (offset, size) = (area.need_big("offset")?, area.need_big("size")?);
    let end = offset.checked_add(size).ok_or("LUKS2: key slot area overflows")?;
    if offset % 512 != 0 || offset < areas.0 || end > areas.1 || key_bytes * stripes > size {
        return Err("LUKS2: key material outside the key slot area");
    }
    let priority = match v.get("priority") {
        None => 1,
        Some(p) => limited(p.number().ok_or("LUKS2: bad key slot priority")?, 0, 2)?,
    };
    let k = v.need("kdf")?;
    // the area's key is derived by the KDF; it must have the slot's key size for the AF to line up
    if area.need_number("key_size")? != key_bytes {
        return Err("LUKS2: key slot and area key sizes differ");
    }
    Ok(Slot {
        key_bytes: key_bytes as usize,
        stripes: stripes as usize,
        area: offset,
        kdf: kdf(k)?,
        salt: salt(k)?,
        priority,
    })
}

fn segment(segments: &Value, areas_end: u64, volume_bytes: u64) -> R<Segment> {
    let list = segments.members().ok_or("LUKS2: bad segments")?;
    let [(name, s)] = list else { return Err("LUKS2: exactly one data segment is supported") };
    if name != "0" {
        return Err("LUKS2: exactly one data segment is supported");
    }
    only(s, &["type", "offset", "size", "iv_tweak", "encryption", "sector_size", "flags"])?;
    no_flags(s, "flags")?;
    if s.need_text("type")? != "crypt" || s.need_text("encryption")? != CIPHER {
        return Err("LUKS2: only aes-xts-plain64 is supported (no cipher_null)");
    }
    let sector = s.need_number("sector_size")?;
    if !matches!(sector, 512 | 1024 | 2048 | 4096) {
        return Err("LUKS2: unsupported sector size");
    }
    let offset = s.need_big("offset")?;
    let size = match s.need_text("size")? {
        "dynamic" => None,
        _ => Some(s.need_big("size")?),
    };
    let end = offset.checked_add(size.unwrap_or(0)).ok_or("LUKS2: the data segment overflows")?;
    if offset % sector != 0 || offset < areas_end || offset >= volume_bytes || end > volume_bytes {
        return Err("LUKS2: the data lies outside the volume");
    }
    if size.is_some_and(|n| n == 0 || n % sector != 0) {
        return Err("LUKS2: the data segment has a bad size");
    }
    // a tweak other than 0 is only written during re-encryption
    if s.need_big("iv_tweak")? != 0 {
        return Err("LUKS2: the volume is being re-encrypted");
    }
    Ok(Segment { offset, size, sector: sector as usize })
}

/// The ids in a list of strings like ["0","1"].
fn ids(v: &Value, key: &str) -> R<Vec<u64>> {
    let items = v.need(key)?.items().ok_or("LUKS2: bad digest")?;
    items.iter().map(|i| i.text().and_then(json::decimal).ok_or("LUKS2: bad digest")).collect()
}

/// `size` is the size of one header copy, `volume_bytes` the size of the volume.
pub fn parse(m: &Value, size: u64, volume_bytes: u64) -> R<Metadata> {
    only(m, &["keyslots", "tokens", "segments", "digests", "config"])?;
    m.need("tokens")?.members().ok_or("LUKS2: bad tokens")?;
    let config = m.need("config")?;
    only(config, &["json_size", "keyslots_size", "flags", "requirements"])?;
    if let Some(r) = config.get("requirements") {
        only(r, &["mandatory"])?;
        no_flags(r, "mandatory")?;
    }
    let start = 2 * size;
    let end = start.checked_add(config.need_big("keyslots_size")?).ok_or("LUKS2: the key slot area overflows")?;
    let segment = segment(m.need("segments")?, end, volume_bytes)?;
    let digests = m.need("digests")?.members().ok_or("LUKS2: bad digests")?;
    let [(_, d)] = digests else { return Err("LUKS2: exactly one digest is supported") };
    only(d, &["type", "keyslots", "segments", "hash", "iterations", "salt", "digest"])?;
    if d.need_text("type")? != "pbkdf2" || d.need_text("hash")? != "sha256" || ids(d, "segments")? != [0] {
        return Err("LUKS2: only a pbkdf2-sha256 digest of segment 0 is supported");
    }
    let bound = ids(d, "keyslots")?;
    let digest = json::base64(d.need_text("digest")?).ok_or("LUKS2: bad digest")?;
    if !(16..=64).contains(&digest.len()) {
        return Err("LUKS2: bad digest");
    }
    let digest =
        Digest { iterations: limited(d.need_number("iterations")?, 1, MAX_ITERATIONS)? as u32, salt: salt(d)?, digest };
    let mut slots = Vec::new();
    let all = m.need("keyslots")?.members().ok_or("LUKS2: bad key slots")?;
    if all.len() > MAX_SLOTS {
        return Err("LUKS2: too many key slots");
    }
    for (id, v) in all {
        let id = json::decimal(id).ok_or("LUKS2: bad key slot id")?;
        let s = slot(v, (start, end))?;
        // only slots the digest names can open the segment
        if bound.contains(&id) && s.priority > 0 {
            slots.push(s);
        }
    }
    let key = slots.first().map(|s| s.key_bytes);
    if slots.is_empty() || slots.iter().any(|s| Some(s.key_bytes) != key) {
        return Err("LUKS2: no usable key slot");
    }
    slots.sort_by_key(|s| core::cmp::Reverse(s.priority));
    Ok(Metadata { segment, slots, digest })
}
