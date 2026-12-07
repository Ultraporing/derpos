//! Unlocking LUKS1 volumes (aes-xts-plain64, sha256) with the user's passphrase, read only. `unlock` gives a block
//! device that decrypts while reading; the filesystems mount it like any other volume.

pub mod header;

use crate::block::{BlockDevice, Result};
use crate::crypto::pbkdf2::pbkdf2_hmac_sha256;
use crate::crypto::sha256::sha256;
use crate::crypto::xts::Xts;
use crate::part::Volume;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use header::{DIGEST, HEADER_BYTES, Header, Slot};

const SECTOR: usize = 512;

/// Key bytes that are overwritten when dropped.
struct Key(Vec<u8>);

impl Drop for Key {
    fn drop(&mut self) {
        self.0.fill(0);
        core::hint::black_box(&self.0);
    }
}

struct Decrypted {
    volume: Volume,
    payload: u64,
    xts: Xts,
}

impl BlockDevice for Decrypted {
    fn sector_size(&self) -> usize {
        SECTOR
    }
    fn sector_count(&self) -> u64 {
        self.volume.sectors - self.payload
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.volume.read(self.payload.saturating_add(lba), buf)?;
        decrypt(&self.xts, lba, buf);
        Ok(())
    }
    fn write(&self, _lba: u64, _buf: &[u8]) -> Result<()> {
        Err("unlocked volumes are read-only")
    }
    fn flush(&self) -> Result<()> {
        Ok(())
    }
}

/// plain64: the tweak is the sector number, counted from the start of the encrypted area.
fn decrypt(xts: &Xts, first: u64, data: &mut [u8]) {
    for (n, sector) in data.chunks_mut(SECTOR).enumerate() {
        xts.decrypt(u128::from(first + n as u64), sector);
    }
}

/// The anti-forensic merge: the key is spread over `stripes` blocks so that wiping any of them destroys it.
fn merge(material: &[u8], key_bytes: usize) -> Key {
    let mut key = Key(vec![0; key_bytes]);
    let stripes = material.len() / key_bytes;
    for (n, stripe) in material.chunks_exact(key_bytes).enumerate() {
        key.0.iter_mut().zip(stripe).for_each(|(k, s)| *k ^= s);
        if n + 1 < stripes {
            for (index, chunk) in key.0.chunks_mut(32).enumerate() {
                let mut input = [0u8; 36];
                input[..4].copy_from_slice(&(index as u32).to_be_bytes());
                input[4..4 + chunk.len()].copy_from_slice(chunk);
                let hash = sha256(&input[..4 + chunk.len()]);
                chunk.copy_from_slice(&hash[..chunk.len()]);
            }
        }
    }
    key
}

/// The master key if the passphrase opens this slot.
fn try_slot(volume: &Volume, header: &Header, slot: &Slot, passphrase: &[u8]) -> Result<Option<Key>> {
    let mut derived = Key(vec![0; header.key_bytes]);
    pbkdf2_hmac_sha256(passphrase, &slot.salt, slot.iterations, &mut derived.0);
    let bytes = header.key_bytes * slot.stripes;
    let mut material = Key(vec![0; bytes.div_ceil(SECTOR) * SECTOR]);
    volume.read(slot.offset, &mut material.0)?;
    let xts = Xts::new(&derived.0).ok_or("LUKS: unsupported key size")?;
    decrypt(&xts, 0, &mut material.0);
    let master = merge(&material.0[..bytes], header.key_bytes);
    let mut digest = [0u8; DIGEST];
    pbkdf2_hmac_sha256(&master.0, &header.digest_salt, header.digest_iterations, &mut digest);
    let difference = digest.iter().zip(header.digest).fold(0, |d, (a, b)| d | (a ^ b));
    Ok((difference == 0).then_some(master))
}

/// The decrypting view of the volume, or why there is none.
pub fn unlock(volume: &Volume, passphrase: &[u8]) -> Result<Arc<dyn BlockDevice>> {
    let mut raw = [0u8; HEADER_BYTES];
    volume.read(0, &mut raw)?;
    let header = header::parse(&raw, volume.sectors)?;
    for slot in &header.slots {
        if let Some(master) = try_slot(volume, &header, slot, passphrase)? {
            let xts = Xts::new(&master.0).ok_or("LUKS: unsupported key size")?;
            return Ok(Arc::new(Decrypted { volume: volume.clone(), payload: header.payload, xts }));
        }
    }
    Err("wrong passphrase")
}
