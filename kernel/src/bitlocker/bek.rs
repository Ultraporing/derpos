//! BitLocker startup key files (`<GUID>.BEK`, usually on a USB stick): a 48-byte header like the FVE metadata header
//! (size, version 1, header size 48, size again, the GUID of the key protector, ...), then one entry "startup key /
//! external key" with the protector's GUID and time, and inside it the 32-byte external key, optionally the text
//! "ExternalKey" and (Windows 11) the GUID of the volume. The file is hostile input like a disk: every size is checked.

use super::keys::Key;
use super::meta::entries;
use crate::block::Result;

const HEADER: usize = 48;
const ENTRY: usize = 8;
/// GUID and time of the protector at the start of the external key entry.
const KEY_HEADER: usize = 24;
/// Real files are 156 to 180 bytes; anything much larger is not a startup key.
pub const MAX_FILE: usize = 4096;

pub struct StartupKey {
    /// The GUID of the key protector this file opens.
    pub vmk: [u8; 16],
    pub key: Key,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The key in `file`, or why it is not a startup key of the volume with `volume_guid`.
pub fn parse(file: &[u8], volume_guid: &[u8; 16]) -> Result<StartupKey> {
    let bad = Err("not a BitLocker startup key file (.BEK), or a damaged one");
    if file.len() < HEADER + ENTRY + KEY_HEADER || file.len() > MAX_FILE {
        return bad;
    }
    if u32_at(file, 0) as usize != file.len() || u32_at(file, 4) != 1 || u32_at(file, 8) as usize != HEADER {
        return bad;
    }
    let entry = &file[HEADER..];
    let size = usize::from(u16::from_le_bytes([entry[0], entry[1]]));
    // one entry: type 6 (startup key), value 9 (external key)
    if size < ENTRY + KEY_HEADER || size > entry.len() || entry[2..6] != [6, 0, 9, 0] {
        return bad;
    }
    let vmk: [u8; 16] = core::array::from_fn(|i| file[16 + i]);
    if entry[ENTRY..ENTRY + 16] != vmk {
        return bad;
    }
    let mut key = None;
    for (kind, value, data) in entries(&entry[ENTRY + KEY_HEADER..size])? {
        // properties, and the volume GUID entry of Windows 11
        if kind != 0 && kind != 0x19 {
            return bad;
        }
        match value {
            // the key: encryption method (4 bytes), 32 key bytes
            1 if data.len() == 4 + 32 && key.is_none() => key = Some(Key(data[4..].to_vec())),
            2 => {}
            0x17 if data.len() >= 16 => {
                if data[..16] != volume_guid[..] {
                    return Err("this startup key file belongs to another BitLocker volume");
                }
            }
            _ => return bad,
        }
    }
    match key {
        Some(key) => Ok(StartupKey { vmk, key }),
        None => bad,
    }
}

/// A file like Windows writes it is read; cut, grown, with a wrong size, another volume's GUID or a damaged entry
/// it is refused, and no damaged byte panics.
pub fn selftest() -> bool {
    let guid: [u8; 16] = core::array::from_fn(|i| i as u8 + 1);
    let volume: [u8; 16] = [0x77; 16];
    let mut file = alloc::vec::Vec::new();
    let mut header = [0u8; HEADER];
    header[4] = 1;
    header[8] = HEADER as u8;
    header[16..32].copy_from_slice(&guid);
    file.extend(header);
    let inner: alloc::vec::Vec<u8> = [
        &[24u8, 0, 0x19, 0, 0x17, 0, 1, 0][..],
        &volume[..],
        &[0x2C, 0, 0, 0, 1, 0, 1, 0, 0x02, 0x20, 0, 0][..],
        &[0x5A; 32][..],
    ]
    .concat();
    let size = (ENTRY + KEY_HEADER + inner.len()) as u16;
    file.extend(size.to_le_bytes());
    file.extend([6, 0, 9, 0, 1, 0]);
    file.extend(guid);
    file.extend([0u8; 8]);
    file.extend(&inner);
    let total = file.len() as u32;
    file[..4].copy_from_slice(&total.to_le_bytes());
    file[12..16].copy_from_slice(&total.to_le_bytes());
    let good = parse(&file, &volume).is_ok_and(|k| k.vmk == guid && k.key.0 == [0x5A; 32]);
    let other = parse(&file, &[0; 16]).is_err();
    let cut = (0..file.len()).all(|n| parse(&file[..n], &volume).is_err());
    let mut longer = file.clone();
    longer.push(0);
    let grown = parse(&longer, &volume).is_err();
    for at in 0..file.len() {
        let mut damaged = file.clone();
        damaged[at] ^= 0xFF;
        let _ = parse(&damaged, &volume);
    }
    good && other && cut && grown
}
