//! Hostile metadata without a disk: entry lists with impossible sizes, key protectors cut short, and layouts that
//! would put the decrypted view's holes outside the volume or on top of each other. Whole volumes (made by
//! Windows) are tested by the regress group `bitlocker`.

use super::meta::{self, AREA, Meta, Method, Wrapped, check_layout, entries, vmk};
use alloc::vec;
use alloc::vec::Vec;

fn entry(kind: u16, value: u16, data: &[u8]) -> Vec<u8> {
    let mut e = Vec::new();
    e.extend(((8 + data.len()) as u16).to_le_bytes());
    e.extend(kind.to_le_bytes());
    e.extend(value.to_le_bytes());
    e.extend(1u16.to_le_bytes());
    e.extend(data);
    e
}

/// A password protector: 28 bytes of VMK header, a stretch key with salt and a wrapped key.
fn password_vmk() -> Vec<u8> {
    let mut v = vec![0u8; 28];
    v[26..28].copy_from_slice(&meta::protection::PASSWORD.to_le_bytes());
    v.extend(entry(0, 3, &[7u8; 20]));
    v.extend(entry(0, 5, &[9u8; 12 + 16 + 44]));
    v
}

fn layout(areas: [u64; 3], header_offset: u64, header_size: u64) -> Meta {
    let w = Wrapped { nonce: [0; 12], tag: [0; 16], data: Vec::new() };
    Meta {
        sector: 512,
        to_go: false,
        method: Method::Xts128,
        areas,
        header_offset,
        header_size,
        vmks: Vec::new(),
        fvek: w.clone(),
        validation: w,
        hash: [0; 32],
        copy: 0,
        volume_guid: [0; 16],
    }
}

pub fn selftest() -> bool {
    let good = password_vmk();
    let parsed =
        vmk(&good).is_ok_and(|v| v.salt == Some([7; 16]) && v.wrapped.as_ref().is_some_and(|w| w.data.len() == 44));
    // an entry size below its header (dislocker CVE-2026-107635) and one past the end (CVE-2026-107634)
    let mut small = good.clone();
    small[28..30].copy_from_slice(&4u16.to_le_bytes());
    let mut long = good.clone();
    long[28..30].copy_from_slice(&0x7000u16.to_le_bytes());
    let mut short_salt = vec![0u8; 28];
    short_salt[26..28].copy_from_slice(&meta::protection::PASSWORD.to_le_bytes());
    short_salt.extend(entry(0, 3, &[7u8; 10]));
    let refused = vmk(&small).is_err() && vmk(&long).is_err() && vmk(&short_salt).is_err() && vmk(&good[..20]).is_err();
    let list = [entry(2, 8, &good), entry(3, 5, &[1u8; 60]), entry(0xF, 0xF, &[0u8; 16])].concat();
    let listed = entries(&list).is_ok_and(|e| e.len() == 3);
    // every damaged byte and every cut: an answer, never a panic
    for at in 0..list.len() {
        let mut bad = list.clone();
        bad[at] ^= 0xA5;
        if let Ok(e) = entries(&bad) {
            e.iter().filter(|(k, v, _)| (*k, *v) == (2, 8)).for_each(|(_, _, d)| drop(vmk(d)));
        }
        let _ = entries(&list[..at]);
    }
    let bytes = 100 << 20;
    let sane = check_layout(&layout([0x200_0000, 0x300_0000, 0x400_0000], 0x210_0000, 8192), bytes).is_ok();
    let bad_layouts = [
        layout([0x200_0000, 0x200_8000, 0x400_0000], 0x210_0000, 8192), // two areas overlap
        layout([0x200_0000, 0x300_0000, bytes - AREA + 512], 0x210_0000, 8192), // past the end
        layout([0x200_0000, 0x300_0000, 0x400_0000], 0x200_1000, 8192), // boot sectors inside an area
        layout([0x200_0000, 0x300_0000, 0x400_0000], 4096, 8192),       // boot sectors over themselves
        layout([0x200_0000, 0x300_0000, 0x400_0100], 0x210_0000, 8192), // not aligned
        layout([0x200_0000, 0x300_0000, 0x400_0000], u64::MAX - 4095, 8192), // overflow
        layout([0x200_0000, 0x300_0000, 0x400_0000], 0x210_0000, 0),    // no boot sectors
    ];
    let layouts = bad_layouts.iter().all(|m| check_layout(m, bytes).is_err());
    parsed && refused && listed && sane && layouts
}
