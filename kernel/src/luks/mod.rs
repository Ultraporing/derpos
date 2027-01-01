//! Unlocking LUKS1 and LUKS2 volumes (aes-xts-plain64) with the user's passphrase. `unlock` gives a block device
//! that decrypts while reading and encrypts while writing; the filesystems mount it like any other volume, read-only
//! unless `mount -w` asks for writes. The header and the key slots are never written.

pub mod header;
pub mod json;
mod luks2;
pub mod meta;
mod metatest;
mod v2;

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

/// The decrypting view of the data area. `sector` is the size of the encryption sectors (512 to 4096 bytes): it
/// is also this device's sector size. The tweak counts 512-byte units even for larger sectors (cryptsetup uses
/// `iv_large_sectors` only in plain mode, not for LUKS2): checked against volumes made by cryptsetup.
struct Decrypted {
    volume: Volume,
    /// first 512-byte sector of the data
    first: u64,
    sector: usize,
    count: u64,
    xts: Xts,
}

impl BlockDevice for Decrypted {
    fn sector_size(&self) -> usize {
        self.sector
    }
    fn sector_count(&self) -> u64 {
        self.count
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let at = self.place(lba, buf.len())?;
        self.volume.read(at, buf)?;
        decrypt(&self.xts, at - self.first, buf, self.sector);
        Ok(())
    }
    /// One batch on the volume below, then each request that arrived is decrypted.
    fn read_many(&self, requests: &mut [crate::block::Request<'_>]) {
        let mut inner = Vec::with_capacity(requests.len());
        let mut placed = Vec::with_capacity(requests.len());
        for (i, r) in requests.iter_mut().enumerate() {
            r.result = self.place(r.lba, r.buf.len()).map(|at| {
                inner.push(crate::block::Request::new(at, core::mem::take(&mut r.buf)));
                placed.push(i);
            });
        }
        self.volume.read_many(&mut inner);
        for (r, i) in inner.into_iter().zip(placed) {
            if r.result.is_ok() {
                decrypt(&self.xts, r.lba - self.first, r.buf, self.sector);
            }
            requests[i].result = r.result;
            requests[i].buf = r.buf;
        }
    }
    /// Whole sectors only (`as_512` reads and rewrites the sectors around a smaller write). The header and the key
    /// slots lie before `first` (the parsers make sure of that), so nothing written here can reach them.
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let at = self.place(lba, buf.len())?;
        let mut data = buf.to_vec();
        if !encrypt(&self.xts, at - self.first, &mut data, self.sector) {
            return Err("LUKS: a write that is not whole sectors");
        }
        self.volume.write(at, &data)
    }
    fn flush(&self) -> Result<()> {
        self.volume.flush_disk()
    }
    fn losses(&self) -> u64 {
        self.volume.losses()
    }
}

impl Decrypted {
    /// The 512-byte sector of the volume where `bytes` at sector `lba` of this device start; an error if they do
    /// not lie inside the data area.
    fn place(&self, lba: u64, bytes: usize) -> Result<u64> {
        let count = (bytes / self.sector) as u64;
        if bytes % self.sector != 0 || lba.checked_add(count).is_none_or(|end| end > self.count) {
            return Err("LUKS: access past the end of the data area");
        }
        Ok(lba * (self.sector / SECTOR) as u64 + self.first)
    }
}

/// plain64: the tweak is the number of the 512-byte unit where each sector starts, counted from the start of the
/// encrypted area; `first` is that of the first sector.
fn decrypt(xts: &Xts, first: u64, data: &mut [u8], sector: usize) {
    for (n, s) in data.chunks_mut(sector).enumerate() {
        xts.decrypt(u128::from(first + (n * sector / SECTOR) as u64), s);
    }
}

/// The same tweaks as `decrypt`, the other way. False if a sector is not whole.
fn encrypt(xts: &Xts, first: u64, data: &mut [u8], sector: usize) -> bool {
    data.chunks_mut(sector).enumerate().all(|(n, s)| xts.encrypt(u128::from(first + (n * sector / SECTOR) as u64), s))
}

/// The device for the data area, seen with 512-byte sectors.
fn decrypted(volume: &Volume, first: u64, sector: usize, count: u64, key: &Key) -> Result<Arc<dyn BlockDevice>> {
    let xts = Xts::new(&key.0).ok_or("LUKS: unsupported key size")?;
    Ok(crate::part::as_512(Arc::new(Decrypted { volume: volume.clone(), first, sector, count, xts })))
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
                input.fill(0);
                core::hint::black_box(&input);
            }
        }
    }
    key
}

/// Reads the key material at `offset` (512-byte sectors), decrypts it with `derived` and merges it.
fn material(volume: &Volume, offset: u64, derived: &Key, key_bytes: usize, stripes: usize) -> Result<Key> {
    let bytes = key_bytes * stripes;
    let mut material = Key(vec![0; bytes.div_ceil(SECTOR) * SECTOR]);
    volume.read(offset, &mut material.0)?;
    let xts = Xts::new(&derived.0).ok_or("LUKS: unsupported key size")?;
    decrypt(&xts, 0, &mut material.0, SECTOR);
    Ok(merge(&material.0[..bytes], key_bytes))
}

/// Does the master key give the stored digest? (Compared in constant time.)
fn digest_matches(master: &Key, salt: &[u8], iterations: u32, expected: &[u8]) -> bool {
    let mut digest = Key(vec![0; expected.len()]);
    pbkdf2_hmac_sha256(&master.0, salt, iterations, &mut digest.0);
    digest.0.iter().zip(expected).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// The master key if the passphrase opens this LUKS1 slot.
fn try_slot(volume: &Volume, header: &Header, slot: &Slot, passphrase: &[u8]) -> Result<Option<Key>> {
    let mut derived = Key(vec![0; header.key_bytes]);
    pbkdf2_hmac_sha256(passphrase, &slot.salt, slot.iterations, &mut derived.0);
    let master = material(volume, slot.offset, &derived, header.key_bytes, slot.stripes)?;
    let ok = digest_matches(&master, &header.digest_salt, header.digest_iterations, &header.digest[..DIGEST]);
    Ok(ok.then_some(master))
}

fn unlock1(volume: &Volume, passphrase: &[u8], raw: &[u8; HEADER_BYTES]) -> Result<Arc<dyn BlockDevice>> {
    let header = header::parse(raw, volume.sectors)?;
    for slot in &header.slots {
        if let Some(master) = try_slot(volume, &header, slot, passphrase)? {
            let count = volume.sectors - header.payload;
            return decrypted(volume, header.payload, SECTOR, count, &master);
        }
    }
    Err("wrong passphrase")
}

/// The decrypting view of the volume, or why there is none.
pub fn unlock(volume: &Volume, passphrase: &[u8]) -> Result<Arc<dyn BlockDevice>> {
    let mut raw = [0u8; HEADER_BYTES];
    volume.read(0, &mut raw)?;
    match (&raw[..6] == b"LUKS\xba\xbe", raw[6..8] == [0, 2]) {
        (true, true) => luks2::unlock(volume, passphrase),
        // a damaged LUKS2 primary header has no magic: the secondary copy may still be good
        (false, _) if v2::has_secondary(volume) => luks2::unlock(volume, passphrase),
        _ => unlock1(volume, passphrase, &raw),
    }
}

/// The selftests of the parsers: hostile LUKS1 headers and the JSON of LUKS2.
pub fn selftest() -> bool {
    header::selftest() && json::selftest() && metatest::selftest()
}
