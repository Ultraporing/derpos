//! Unlocking BitLocker volumes (Windows 7 and later, also BitLocker To Go) with the user password, the recovery
//! password or a startup key file (.BEK); a suspended volume (clear key) opens with any input. `unlock` gives a
//! block device that decrypts while reading and encrypts while writing, laid out like the volume Windows sees:
//! - the first `header_size` bytes (the file system's boot sectors) come from where BitLocker moved them,
//! - the three metadata areas and that moved copy read as zeros and refuse writes,
//! - everything else is decrypted in place.
//!
//! Ciphers: AES-XTS 128/256, AES-CBC 128/256, AES-CBC with the Elephant diffuser 128/256. Not supported: TPM (also
//! TPM with startup key) and smart card protectors (the recovery password opens those volumes), Windows Vista
//! volumes, and volumes that are being converted. The metadata is never written.

pub mod bek;
pub mod keys;
pub mod meta;
pub mod sector;
mod test;

use crate::block::{BlockDevice, Result};
use crate::part::Volume;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use meta::Meta;
use sector::Cipher;

/// Does the first sector belong to a BitLocker volume?
pub fn is_bitlocker(first: &[u8]) -> bool {
    meta::header_at(first).is_some()
}

/// What a byte of the decrypted view maps to.
enum Place {
    /// encrypted at this byte offset of the volume
    Crypt(u64),
    Zero,
}

struct Decrypted {
    volume: Volume,
    sector: usize,
    count: u64,
    cipher: Cipher,
    header_offset: u64,
    header_size: u64,
    /// byte ranges that read as zeros: the metadata areas and the moved boot sectors
    zero: Vec<(u64, u64)>,
}

impl Decrypted {
    /// Where the view's byte `at` is, and how many bytes from there map the same way.
    fn place(&self, at: u64) -> (Place, u64) {
        if at < self.header_size {
            return (Place::Crypt(self.header_offset + at), self.header_size - at);
        }
        if let Some(&(start, len)) = self.zero.iter().find(|&&(start, len)| at >= start && at < start + len) {
            return (Place::Zero, start + len - at);
        }
        let next = self.zero.iter().map(|&(start, _)| start).filter(|&s| s > at).min().unwrap_or(u64::MAX);
        (Place::Crypt(at), next - at)
    }

    /// Calls `each` with (view offset, place, bytes) for the pieces of a whole-sector access.
    fn pieces(&self, lba: u64, bytes: usize, mut each: impl FnMut(usize, Place, usize) -> Result<()>) -> Result<()> {
        let count = (bytes / self.sector) as u64;
        if bytes % self.sector != 0 || lba.checked_add(count).is_none_or(|end| end > self.count) {
            return Err("BitLocker: access past the end of the volume");
        }
        let start = lba * self.sector as u64;
        let mut done = 0usize;
        while done < bytes {
            let (place, run) = self.place(start + done as u64);
            let n = (run.min((bytes - done) as u64)) as usize;
            each(done, place, n)?;
            done += n;
        }
        Ok(())
    }
}

impl BlockDevice for Decrypted {
    fn sector_size(&self) -> usize {
        self.sector
    }
    fn sector_count(&self) -> u64 {
        self.count
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.pieces(lba, buf.len(), |at, place, n| {
            let part = &mut buf[at..at + n];
            match place {
                Place::Zero => part.fill(0),
                Place::Crypt(source) => {
                    self.volume.read(source / 512, part)?;
                    self.cipher.decrypt(source, self.sector, part);
                }
            }
            Ok(())
        })
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        // checked whole first, so that a refused write changes nothing
        self.pieces(lba, buf.len(), |_, place, _| match place {
            Place::Zero => Err("BitLocker: a write into the metadata areas is refused"),
            Place::Crypt(_) => Ok(()),
        })?;
        self.pieces(lba, buf.len(), |at, place, n| {
            let Place::Crypt(target) = place else { return Ok(()) };
            let mut data = buf[at..at + n].to_vec();
            self.cipher.encrypt(target, self.sector, &mut data);
            self.volume.write(target / 512, &data)
        })
    }
    fn flush(&self) -> Result<()> {
        self.volume.flush_disk()
    }
    fn losses(&self) -> u64 {
        self.volume.losses()
    }
}

/// The decrypting view of the volume and a line about it (method and protector), or why there is none.
/// `key_file`: the contents of a startup key file (.BEK), tried instead of `input`.
pub fn unlock(volume: &Volume, input: &[u8], key_file: Option<&[u8]>) -> Result<(Arc<dyn BlockDevice>, String)> {
    let mut first = [0u8; 512];
    volume.read(0, &mut first)?;
    let meta = meta::parse(volume, &first)?;
    let (key, how) = match key_file {
        Some(file) => (keys::volume_key_from_file(&meta, file)?, "startup key file"),
        None => keys::volume_key(&meta, input)?,
    };
    let cipher = Cipher::new(meta.method, &key).ok_or("BitLocker: unusable volume key")?;
    drop(key);
    let Meta { sector, method, areas, header_offset, header_size, to_go, copy, .. } = meta;
    let mut zero: Vec<(u64, u64)> = areas.iter().map(|&a| (a, meta::AREA)).collect();
    zero.push((header_offset, header_size));
    let count = volume.sectors * 512 / sector as u64;
    let device = Decrypted { volume: volume.clone(), sector, count, cipher, header_offset, header_size, zero };
    let mut about = format!("BitLocker{}, {}, opened with the {how}", if to_go { " To Go" } else { "" }, method.name());
    if copy != 0 {
        about += &format!("; metadata copy {} of 3 used, the copies before it are damaged", copy + 1);
    }
    Ok((crate::part::as_512(Arc::new(device)), about))
}

/// The selftests: AES-CCM, recovery passwords, the sector ciphers and hostile metadata.
pub fn selftest() -> bool {
    crate::crypto::ccm::selftest() && keys::selftest() && bek::selftest() && sector::selftest() && test::selftest()
}
