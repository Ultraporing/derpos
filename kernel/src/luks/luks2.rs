//! Opening a LUKS2 key slot: the KDF (pbkdf2-sha256, argon2i, argon2id) turns the passphrase into the key of the
//! slot's area, that decrypts the anti-forensic split, the merge gives the volume key, and the digest confirms it.
//!
//! Argon2 needs as much memory as the header asks for. The header is foreign: a slot that asks for more than half
//! of the free memory is not tried, and the user is told how much it needs.

use super::meta::{self, Kdf, Metadata};
use super::{Key, SECTOR, decrypted, digest_matches, material, v2};
use crate::block::{BlockDevice, Result};
use crate::crypto::argon2;
use crate::crypto::pbkdf2::pbkdf2_hmac_sha256;
use crate::part::Volume;
use crate::println;
use alloc::sync::Arc;
use alloc::vec;

/// Memory an Argon2 may take: half of what is free now.
fn spare() -> u64 {
    (crate::mem::stats().0 / 2) as u64
}

/// The volume key if the passphrase opens this slot.
fn try_slot(volume: &Volume, m: &Metadata, slot: &meta::Slot, passphrase: &[u8]) -> Result<Option<Key>> {
    let mut derived = Key(vec![0; slot.key_bytes]);
    match &slot.kdf {
        Kdf::Pbkdf2 { iterations } => pbkdf2_hmac_sha256(passphrase, &slot.salt, *iterations, &mut derived.0),
        Kdf::Argon2(p) => argon2::hash(p, passphrase, &slot.salt, &[], &[], &mut derived.0)?,
    }
    let master = material(volume, slot.area / SECTOR as u64, &derived, slot.key_bytes, slot.stripes)?;
    let ok = digest_matches(&master, &m.digest.salt, m.digest.iterations, &m.digest.digest);
    Ok(ok.then_some(master))
}

pub fn unlock(volume: &Volume, passphrase: &[u8]) -> Result<Arc<dyn BlockDevice>> {
    let header = v2::read(volume)?;
    let volume_bytes = volume.sectors.checked_mul(SECTOR as u64).ok_or("LUKS2: volume too big")?;
    let m = meta::parse(&header.metadata, header.size, volume_bytes)?;
    drop(header);
    let mut too_big = false;
    for slot in &m.slots {
        if let Kdf::Argon2(p) = &slot.kdf {
            let need = p.blocks() * 1024;
            if need > spare() {
                println!(
                    "LUKS2: a key slot needs {} MiB of memory for Argon2, only {} MiB can be spared: \
                     start DerpOS with more memory",
                    need >> 20,
                    spare() >> 20
                );
                too_big = true;
                continue;
            }
        }
        if let Some(master) = try_slot(volume, &m, slot, passphrase)? {
            let s = &m.segment;
            let end = s.size.map_or(volume_bytes, |size| s.offset + size);
            let count = (end - s.offset) / s.sector as u64;
            if count == 0 {
                return Err("LUKS2: the data segment is empty");
            }
            return decrypted(volume, s.offset / SECTOR as u64, s.sector, count, &master);
        }
    }
    Err(if too_big { "LUKS2: not enough memory for the key slot's Argon2" } else { "wrong passphrase" })
}
