//! The drive letters of an installed Windows: `HKLM\SYSTEM\MountedDevices` names, per `\DosDevices\X:`, the volume
//! that carries the letter in that installation (#74). The data is untrusted (it comes from a foreign disk): only
//! the two exact layouts below are accepted, everything else is skipped.
//!
//! - GPT: 24 bytes, `DMIO:ID:` and the partition's unique GUID as the table stores it.
//! - MBR: 12 bytes, the disk signature (4 bytes) and the partition's byte offset on the disk (8 bytes).

use alloc::string::String;
use alloc::vec::Vec;

/// What identifies a volume in `MountedDevices`.
pub struct VolumeKey {
    pub id: String,
    /// GPT: the partition GUID; MBR: the disk signature, then zeros.
    pub unique: [u8; 16],
    /// First sector on the disk, in 512-byte sectors.
    pub start: u64,
}

/// `\DosDevices\C:` gives `'C'`; any other name (volume GUIDs, `#{...}` entries, `\DosDevices\C:\`) gives `None`.
fn letter(name: &str) -> Option<char> {
    let rest = name.get(..12).filter(|p| p.eq_ignore_ascii_case("\\DosDevices\\")).map(|_| &name[12..])?;
    let mut chars = rest.chars();
    let (letter, colon) = (chars.next()?, chars.next()?);
    (colon == ':' && chars.next().is_none() && letter.is_ascii_alphabetic()).then_some(letter.to_ascii_uppercase())
}

fn matches(data: &[u8], key: &VolumeKey) -> bool {
    match data.len() {
        24 => data.starts_with(b"DMIO:ID:") && data[8..] == key.unique,
        12 => {
            data[..4] == key.unique[..4]
                && u64::from_le_bytes(data[4..12].try_into().unwrap_or([0; 8])) == key.start * 512
        }
        _ => false,
    }
}

/// The letters of the entries (`name`, data) and the volume each one is on, sorted by letter. A letter is given to
/// the first volume that matches it; a volume may carry several letters.
pub fn letters(entries: &[(String, Vec<u8>)], volumes: &[VolumeKey]) -> Vec<(char, String)> {
    let mut found: Vec<(char, String)> = Vec::new();
    for (name, data) in entries {
        let Some(l) = letter(name) else { continue };
        if found.iter().any(|(c, _)| *c == l) {
            continue;
        }
        if let Some(volume) = volumes.iter().find(|v| matches(data, v)) {
            found.push((l, volume.id.clone()));
        }
    }
    found.sort();
    found
}

pub fn selftest() -> bool {
    let guid = [7u8; 16];
    let mut mbr = [0u8; 16];
    mbr[..4].copy_from_slice(&[1, 2, 3, 4]);
    let volumes = [
        VolumeKey { id: String::from("d0p2"), unique: guid, start: 2048 },
        VolumeKey { id: String::from("d1p1"), unique: mbr, start: 2048 },
        VolumeKey { id: String::from("d1p2"), unique: mbr, start: 4096 },
    ];
    let gpt = [b"DMIO:ID:".as_slice(), &guid].concat();
    let offset = |sectors: u64| [&[1u8, 2, 3, 4][..], &(sectors * 512).to_le_bytes()].concat();
    let entries = [
        (String::from("\\DosDevices\\c:"), gpt.clone()),
        (String::from("\\DosDevices\\D:"), offset(4096)),
        (String::from("\\DosDevices\\E:"), offset(2048)),
        (String::from("\\DosDevices\\F:"), offset(9999)), // no such volume
        (String::from("\\DosDevices\\G:\\"), gpt.clone()), // not a letter
        (String::from("\\DosDevices\\H:"), gpt[..20].to_vec()), // wrong length
        (String::from("\\??\\Volume{1}"), gpt.clone()),   // a volume GUID name
        (String::from("\\DosDevices\\C:"), offset(2048)), // the letter is already taken
        (String::from("\\DosDevices\\\u{e9}:"), gpt.clone()), // not ASCII
    ];
    let found = letters(&entries, &volumes);
    let shown: Vec<String> = found.iter().map(|(c, id)| alloc::format!("{c}{id}")).collect();
    shown == ["Cd0p2", "Dd1p2", "Ed1p1"] && letter("\\DosDevices\\").is_none() && letter("").is_none()
}
