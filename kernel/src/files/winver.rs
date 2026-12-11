//! Which Windows an installation is (#74): the file version of its `ntoskrnl.exe`, found in the resource section
//! (`VS_FIXEDFILEINFO`, signature 0xFEEF04BD). Only the PE headers and that one section are read, bounded; the file
//! is untrusted. Windows 11 still says 10.0 in its version number: the build number (22000 and up) tells.

use crate::fs::FileSystem;
use alloc::string::String;

/// The resource section is a few hundred KiB; more than this is not looked at.
const RSRC_MAX: usize = 4 * 1024 * 1024;
const SIGNATURE: [u8; 4] = [0xBD, 0x04, 0xEF, 0xFE];

fn u16_at(d: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?) as usize)
}

fn u32_at(d: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

/// Where the resource section lies in the file: (offset, size) from the PE headers in `head`.
fn rsrc_range(head: &[u8]) -> Option<(usize, usize)> {
    if head.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(head, 0x3C)?;
    if head.get(pe..pe + 4)? != b"PE\0\0" || u16_at(head, pe + 24)? != 0x20B {
        return None; // PE32+ only: a 64-bit kernel
    }
    let (sections, optional) = (u16_at(head, pe + 6)?, u16_at(head, pe + 20)?);
    let resources = u32_at(head, pe + 24 + 112 + 16)?; // data directory 2: the RVA of the resource tree
    let table = pe.checked_add(24)?.checked_add(optional)?;
    for n in 0..sections.min(96) {
        let s = table + n * 40;
        let (size, rva, raw_size, raw) =
            (u32_at(head, s + 8)?, u32_at(head, s + 12)?, u32_at(head, s + 16)?, u32_at(head, s + 20)?);
        if resources >= rva && resources - rva < size.max(raw_size) {
            return (raw_size <= RSRC_MAX).then_some((raw, raw_size));
        }
    }
    None
}

/// The file version (major, minor, build) from the resource bytes.
fn file_version(rsrc: &[u8]) -> Option<(usize, usize, usize)> {
    let at = rsrc.windows(4).position(|w| w == SIGNATURE)?;
    let (ms, ls) = (u32_at(rsrc, at + 8)?, u32_at(rsrc, at + 12)?);
    Some((ms >> 16, ms & 0xFFFF, ls >> 16))
}

fn name_for(major: usize, minor: usize, build: usize) -> &'static str {
    match (major, minor) {
        (10, 0) if build >= 22000 => "Windows 11",
        (10, 0) => "Windows 10",
        (6, 3) => "Windows 8.1",
        (6, 2) => "Windows 8",
        (6, 1) => "Windows 7",
        (6, 0) => "Windows Vista",
        _ => "Windows",
    }
}

/// The name of the Windows whose `ntoskrnl.exe` is `size` bytes; "Windows" if its version cannot be read.
pub fn windows_name(fs: &mut dyn FileSystem, size: u64) -> String {
    let read = |fs: &mut dyn FileSystem, at: usize, len: usize| {
        let mut out = alloc::vec![0u8; len];
        let n = fs.read_at("/Windows/System32/ntoskrnl.exe", at as u64, &mut out).ok()?;
        out.truncate(n);
        Some(out)
    };
    let found = (size <= 64 * 1024 * 1024)
        .then(|| {
            let head = read(fs, 0, 16 * 1024)?;
            let (raw, len) = rsrc_range(&head)?;
            file_version(&read(fs, raw, len)?)
        })
        .flatten();
    String::from(found.map_or("Windows", |(major, minor, build)| name_for(major, minor, build)))
}

pub fn selftest() -> bool {
    let mut rsrc = alloc::vec![0u8; 40];
    rsrc.extend_from_slice(&SIGNATURE);
    rsrc.extend_from_slice(&[0, 0, 1, 0]);
    rsrc.extend_from_slice(&(10u32 << 16 | 0).to_le_bytes());
    rsrc.extend_from_slice(&(22631u32 << 16 | 5).to_le_bytes());
    let mut head = alloc::vec![0u8; 0x400];
    head[..2].copy_from_slice(b"MZ");
    head[0x3C] = 0x80;
    head[0x80..0x84].copy_from_slice(b"PE\0\0");
    head[0x86] = 1; // one section
    head[0x80 + 20] = 0xF0; // optional header size
    head[0x80 + 24] = 0x0B;
    head[0x80 + 25] = 0x02;
    head[0x80 + 24 + 128..0x80 + 24 + 132].copy_from_slice(&0x5000u32.to_le_bytes()); // resources at RVA 0x5000
    let s = 0x80 + 24 + 0xF0;
    head[s + 8..s + 12].copy_from_slice(&0x1000u32.to_le_bytes());
    head[s + 12..s + 16].copy_from_slice(&0x5000u32.to_le_bytes());
    head[s + 16..s + 20].copy_from_slice(&0x200u32.to_le_bytes());
    head[s + 20..s + 24].copy_from_slice(&0x3000u32.to_le_bytes());
    rsrc_range(&head) == Some((0x3000, 0x200))
        && file_version(&rsrc) == Some((10, 0, 22631))
        && name_for(10, 0, 22631) == "Windows 11"
        && name_for(10, 0, 19045) == "Windows 10"
        && name_for(6, 1, 7601) == "Windows 7"
        && rsrc_range(&head[..0x90]).is_none()
        && file_version(&[0u8; 8]).is_none()
}
