//! The BitLocker volume header and FVE metadata (Windows 7 and later; format as documented by libbde's "BitLocker
//! Drive Encryption (BDE) format" and as read by cryptsetup's BITLK code). All of it comes from a foreign disk:
//! every size is checked against its parent before use (dislocker CVE-2026-107634/107635 were sizes trusted and an
//! entry size below its header). The three metadata copies are tried in order; a copy counts only with the right
//! signature, version, size and CRC32. The CRC protects against damage, not against an attacker: the SHA-256 of
//! the chosen copy is checked later against the validation hash, which only the volume master key can decrypt.

use crate::block::Result;
use crate::crypto::crc32::crc32;
use crate::crypto::sha256::sha256;
use crate::part::Volume;
use alloc::vec;
use alloc::vec::Vec;

/// Each metadata copy owns 64 KiB of the volume.
pub const AREA: u64 = 64 * 1024;
const SIGNATURE: &[u8; 8] = b"-FVE-FS-";
const TO_GO: &[u8; 8] = b"MSWIN4.1";
const BOOT_CODE: [u8; 3] = [0xEB, 0x58, 0x90];
const BOOT_CODE_VISTA: [u8; 3] = [0xEB, 0x52, 0x90];
pub const GUID_NORMAL: [u8; 16] =
    [0x3b, 0xd6, 0x67, 0x49, 0x29, 0x2e, 0xd8, 0x4a, 0x83, 0x99, 0xf6, 0xa3, 0x39, 0xe3, 0xd0, 0x01];
const GUID_EOW: [u8; 16] =
    [0x3b, 0x4d, 0xa8, 0x92, 0x80, 0xdd, 0x0e, 0x4d, 0x9e, 0x4e, 0xb1, 0xe3, 0x28, 0x4e, 0xae, 0xd8];
const BLOCK_HEADER: usize = 64;
const META_HEADER: usize = 48;
const ENTRY: usize = 8;
const STATE_NORMAL: u16 = 4;
const MAX_VMKS: usize = 32;
/// A wrapped key is a key entry of at most 12 + 64 bytes; anything far larger is not a key.
const MAX_WRAPPED: usize = 256;

pub const NONCE: usize = 12;
pub const TAG: usize = 16;

/// Where the header block (the GUID and the three metadata offsets) starts in the first sector.
pub const HEADER_AT: usize = 160;
pub const HEADER_AT_TO_GO: usize = 424;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Method {
    Elephant128,
    Elephant256,
    Cbc128,
    Cbc256,
    Xts128,
    Xts256,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Elephant128 => "AES-CBC 128 with Elephant diffuser",
            Method::Elephant256 => "AES-CBC 256 with Elephant diffuser",
            Method::Cbc128 => "AES-CBC 128",
            Method::Cbc256 => "AES-CBC 256",
            Method::Xts128 => "AES-XTS 128",
            Method::Xts256 => "AES-XTS 256",
        }
    }
}

/// A key wrapped with AES-CCM.
#[derive(Clone)]
pub struct Wrapped {
    pub nonce: [u8; NONCE],
    pub tag: [u8; TAG],
    pub data: Vec<u8>,
}

pub mod protection {
    pub const CLEAR: u16 = 0x0000;
    pub const TPM: u16 = 0x0100;
    pub const STARTUP_KEY: u16 = 0x0200;
    pub const TPM_PIN: u16 = 0x0500;
    pub const RECOVERY: u16 = 0x0800;
    pub const SMART_CARD: u16 = 0x1000;
    pub const PASSWORD: u16 = 0x2000;
}

/// A protector of the volume master key.
pub struct Vmk {
    pub protection: u16,
    /// The protector's GUID as stored (a startup key file names it).
    pub guid: [u8; 16],
    pub salt: Option<[u8; 16]>,
    pub wrapped: Option<Wrapped>,
    /// A clear key (suspended protection): the key that unwraps `wrapped`, stored without protection.
    pub clear: Option<super::keys::Key>,
}

pub struct Meta {
    /// Encryption sector size: 512 or 4096 bytes.
    pub sector: usize,
    pub to_go: bool,
    pub method: Method,
    /// Byte offsets of the three metadata areas.
    pub areas: [u64; 3],
    /// The first `header_size` bytes of the volume are stored (encrypted) at `header_offset`.
    pub header_offset: u64,
    pub header_size: u64,
    pub vmks: Vec<Vmk>,
    pub fvek: Wrapped,
    pub validation: Wrapped,
    /// SHA-256 of the metadata copy that was used (compared with the decrypted validation hash).
    pub hash: [u8; 32],
    /// Which of the three copies was used (0 to 2).
    pub copy: usize,
    /// The volume's GUID (FVE metadata header), named in newer startup key files.
    pub volume_guid: [u8; 16],
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| b[at + i]))
}

/// The start of the header block if the first sector is BitLocker's (also BitLocker To Go, a FAT boot sector with
/// the BitLocker GUID); `None` otherwise.
pub fn header_at(first: &[u8]) -> Option<usize> {
    if first.len() < 512 {
        return None;
    }
    if &first[3..11] == SIGNATURE {
        return Some(HEADER_AT);
    }
    let guid = &first[HEADER_AT_TO_GO..HEADER_AT_TO_GO + 16];
    (&first[3..11] == TO_GO && (guid == GUID_NORMAL || guid == GUID_EOW)).then_some(HEADER_AT_TO_GO)
}

/// A wrapped key (AES-CCM) from the data of an entry: nonce, tag, then the encrypted key entry.
fn wrapped(data: &[u8]) -> Result<Wrapped> {
    if data.len() < NONCE + TAG + ENTRY + 4 || data.len() > NONCE + TAG + MAX_WRAPPED {
        return Err("BitLocker: a wrapped key has an impossible size");
    }
    Ok(Wrapped {
        nonce: core::array::from_fn(|i| data[i]),
        tag: core::array::from_fn(|i| data[NONCE + i]),
        data: data[NONCE + TAG..].to_vec(),
    })
}

/// Splits `b` into entries (size, type, value type, version, data); an error for a size below the entry header or
/// past the end. A size of 0 ends the list.
pub(super) fn entries(b: &[u8]) -> Result<Vec<(u16, u16, &[u8])>> {
    let mut list = Vec::new();
    let mut at = 0;
    while b.len() - at >= ENTRY {
        let size = u16_at(b, at) as usize;
        if size == 0 {
            break;
        }
        if size < ENTRY || size > b.len() - at {
            return Err("BitLocker: a metadata entry has an impossible size");
        }
        list.push((u16_at(b, at + 2), u16_at(b, at + 4), &b[at + ENTRY..at + size]));
        at += size;
    }
    Ok(list)
}

/// A VMK entry: 28 bytes (GUID, time, unknown, protection), then its own entries.
pub(super) fn vmk(data: &[u8]) -> Result<Vmk> {
    if data.len() < 28 {
        return Err("BitLocker: a key protector entry is too short");
    }
    let guid = core::array::from_fn(|i| data[i]);
    let mut vmk = Vmk { protection: u16_at(data, 26), guid, salt: None, wrapped: None, clear: None };
    // the protectors DerpOS can use must be well formed; the others are only named in the refusal
    let usable = matches!(
        vmk.protection,
        protection::CLEAR | protection::RECOVERY | protection::PASSWORD | protection::STARTUP_KEY
    );
    let bad = || Err("BitLocker: a key protector entry has an impossible size");
    for (kind, value, inner) in entries(&data[28..])? {
        // only properties belong here; other kinds are skipped (unknown protectors carry their own)
        if kind != 0 {
            continue;
        }
        match value {
            // stretch key: encryption method (4 bytes), salt
            3 if inner.len() >= 20 => vmk.salt = Some(core::array::from_fn(|i| inner[4 + i])),
            5 if vmk.wrapped.is_none() => match wrapped(inner) {
                Ok(w) => vmk.wrapped = Some(w),
                Err(e) if usable => return Err(e),
                Err(_) => {}
            },
            // a key in the clear: encryption method (4 bytes), the key
            1 if inner.len() == 4 + 32 && vmk.clear.is_none() => {
                vmk.clear = Some(super::keys::Key(inner[4..].to_vec()));
            }
            3 | 1 if usable => return bad(),
            _ => {}
        }
    }
    Ok(vmk)
}

/// The method from its number (the FVE metadata header).
fn method(n: u16) -> Result<Method> {
    Ok(match n {
        0x8000 => Method::Elephant128,
        0x8001 => Method::Elephant256,
        0x8002 => Method::Cbc128,
        0x8003 => Method::Cbc256,
        0x8004 => Method::Xts128,
        0x8005 => Method::Xts256,
        _ => return Err("BitLocker: unknown encryption method"),
    })
}

/// A copy of the metadata at byte `offset`, if it is whole: the block, its size and the validation that follows.
fn copy(volume: &Volume, offset: u64, bytes: u64) -> Option<(Vec<u8>, usize)> {
    if offset % 512 != 0 || offset.checked_add(AREA).is_none_or(|end| end > bytes) {
        return None;
    }
    let mut b = vec![0u8; AREA as usize];
    volume.read(offset / 512, &mut b).ok()?;
    // size in 16-byte units, version 2 (Windows 7 and later)
    let size = usize::from(u16_at(&b, 8)) << 4;
    if &b[..8] != SIGNATURE || u16_at(&b, 10) != 2 || size < BLOCK_HEADER + META_HEADER || size + 88 > AREA as usize {
        return None;
    }
    // the validation block: size, version, CRC32 of the metadata block, then the hash wrapped with the VMK
    let v = &b[size..size + 88];
    let crc = u32_at(v, 4);
    (u16_at(v, 0) >= 88 && u16_at(v, 2) <= 2 && crc32(&b[..size]) == crc).then_some((b, size))
}

/// The metadata of a BitLocker volume, or why it cannot be used. `first` is the volume's first sector.
pub fn parse(volume: &Volume, first: &[u8; 512]) -> Result<Meta> {
    let at = header_at(first).ok_or("not a BitLocker volume")?;
    if first[..3] == BOOT_CODE_VISTA {
        return Err("BitLocker of Windows Vista is not supported");
    }
    if first[..3] != BOOT_CODE {
        return Err("BitLocker: unknown boot code");
    }
    let sector = match u16_at(first, 11) {
        0 | 512 => 512,
        4096 => 4096,
        _ => return Err("BitLocker: unsupported sector size"),
    };
    let guid = &first[at..at + 16];
    if guid == GUID_EOW {
        return Err("BitLocker: the volume is not fully encrypted yet (encryption running or paused): not supported");
    }
    if guid != GUID_NORMAL {
        return Err("BitLocker: unknown volume type");
    }
    let header_areas: [u64; 3] = core::array::from_fn(|i| u64_at(first, at + 16 + 8 * i));
    let bytes = volume.sectors * 512;
    let (index, (b, size)) = header_areas
        .iter()
        .enumerate()
        .find_map(|(i, &o)| copy(volume, o, bytes).filter(|(b, _)| u64_at(b, 32 + 8 * i) == o).map(|c| (i, c)))
        .ok_or("BitLocker: all three metadata copies are damaged")?;
    let block = &b[..size];
    if u16_at(block, 12) != STATE_NORMAL || u16_at(block, 14) != STATE_NORMAL {
        return Err("BitLocker: the volume is being encrypted or decrypted (or that was paused): not supported");
    }
    let areas: [u64; 3] = core::array::from_fn(|i| u64_at(block, 32 + 8 * i));
    let meta_size = u32_at(block, BLOCK_HEADER) as usize;
    if meta_size < META_HEADER || meta_size > size - BLOCK_HEADER {
        return Err("BitLocker: the metadata has an impossible size");
    }
    let method = method(u16_at(block, BLOCK_HEADER + 36))?;
    let mut vmks = Vec::new();
    let (mut fvek, mut header) = (None, None);
    for (kind, value, data) in entries(&block[BLOCK_HEADER + META_HEADER..BLOCK_HEADER + meta_size])? {
        match (kind, value) {
            (2, 8) if vmks.len() < MAX_VMKS => vmks.push(vmk(data)?),
            (2, _) if vmks.len() >= MAX_VMKS => return Err("BitLocker: too many key protectors"),
            (3, 5) if fvek.is_none() => fvek = Some(wrapped(data)?),
            (0xF, 0xF) if data.len() >= 16 => header = Some((u64_at(data, 0), u64_at(data, 8))),
            _ => {}
        }
    }
    let fvek = fvek.ok_or("BitLocker: the metadata has no volume key")?;
    let (header_offset, header_size) =
        header.ok_or("BitLocker: the metadata does not say where the boot sectors are")?;
    // the validation's own entry: size 80, role 0, type 5 (AES-CCM), then nonce, tag and 44 encrypted bytes
    let v = &b[size + 8..size + 88];
    if u16_at(v, 0) != 80 || u16_at(v, 2) != 0 || u16_at(v, 4) != 5 {
        return Err("BitLocker: the metadata validation has an unknown form");
    }
    let validation = wrapped(&v[ENTRY..])?;
    let meta = Meta {
        sector,
        to_go: at == HEADER_AT_TO_GO,
        method,
        areas,
        header_offset,
        header_size,
        vmks,
        fvek,
        validation,
        hash: sha256(block),
        copy: index,
        volume_guid: core::array::from_fn(|i| block[BLOCK_HEADER + 16 + i]),
    };
    check_layout(&meta, bytes)?;
    Ok(meta)
}

/// The regions the decrypted view leaves out lie inside the volume, aligned to the sector size and apart from each
/// other and from the boot sectors at the start; otherwise the view could read or write where it must not.
pub fn check_layout(meta: &Meta, bytes: u64) -> Result<()> {
    let sector = meta.sector as u64;
    let mut regions: Vec<(u64, u64)> = meta.areas.iter().map(|&a| (a, AREA)).collect();
    regions.push((meta.header_offset, meta.header_size));
    regions.push((0, meta.header_size));
    let inside = |&(start, len): &(u64, u64)| {
        start % sector == 0 && len % sector == 0 && len > 0 && start.checked_add(len).is_some_and(|end| end <= bytes)
    };
    if meta.header_size > bytes / 2 || !regions.iter().all(inside) {
        return Err("BitLocker: the metadata areas lie outside the volume or are not aligned");
    }
    for (i, a) in regions.iter().enumerate() {
        for b in &regions[i + 1..] {
            if a.0 < b.0 + b.1 && b.0 < a.0 + a.1 {
                return Err("BitLocker: the metadata areas overlap");
            }
        }
    }
    Ok(())
}
