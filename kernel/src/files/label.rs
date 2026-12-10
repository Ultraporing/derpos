//! The label and the serial number of a file system, read from its boot sector or superblock without mounting it
//! (a few fixed offsets, each behind the file system's own signature). The serial is the stable key of an alias on
//! disks without GPT. A label is hostile input like everything on a foreign disk: `sanitize` decides what is shown.

use crate::part::Volume;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What the first sectors of a volume say about it.
#[derive(Default)]
pub struct Found {
    pub label: Option<String>,
    pub serial: Option<String>,
}

/// The longest name that is shown (characters).
pub const MAX_NAME: usize = 32;

/// Characters that change the direction of text, join, hide or format it: a name with them could show as something
/// else than it is (`U+202E` turns "gpj.exe" around), so they are dropped.
fn invisible(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB)
        || ('\u{E000}'..='\u{F8FF}').contains(&c)
}

/// A name from a disk as it may be shown: no control, direction or invisible characters, no runs of spaces,
/// at most `MAX_NAME` characters. `None` if nothing is left.
pub fn sanitize(raw: &str) -> Option<String> {
    let mut out = String::new();
    for c in raw.chars().filter(|&c| !c.is_control() && !invisible(c)) {
        if c.is_whitespace() && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(if c.is_whitespace() { ' ' } else { c });
    }
    let out: String = out.trim_end().chars().take(MAX_NAME).collect();
    let out = String::from(out.trim_end());
    (!out.is_empty()).then_some(out)
}

/// Bytes of an old code page label: ASCII stays, anything else becomes `?` (the code page is not known).
fn ascii(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| if b.is_ascii() { b as char } else { '?' }).collect()
}

fn utf8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Reads `count` 512-byte sectors from `lba`; `None` if the volume is too small or the read fails.
fn sectors(v: &Volume, lba: u64, count: usize) -> Option<Vec<u8>> {
    let mut buffer = alloc::vec![0u8; count * 512];
    v.read(lba, &mut buffer).ok().map(|()| buffer)
}

/// A FAT label: blank or "NO NAME" means none.
fn fat_label(bytes: &[u8]) -> Option<String> {
    let text = ascii(bytes);
    let text = text.trim();
    (!text.is_empty() && text != "NO NAME").then(|| String::from(text))
}

/// Label and serial of the file system on `v` (each may be missing).
pub fn probe(v: &Volume) -> Found {
    let Some(first) = sectors(v, 0, 1) else { return Found::default() };
    if &first[82..90] == b"FAT32   " && first[66] == 0x29 {
        return Found { label: fat_label(&first[71..82]), serial: Some(format!("fat-{:08x}", le32(&first, 67))) };
    }
    if &first[54..57] == b"FAT" && first[38] == 0x29 {
        return Found { label: fat_label(&first[43..54]), serial: Some(format!("fat-{:08x}", le32(&first, 39))) };
    }
    if &first[3..11] == b"NTFS    " {
        return Found { label: None, serial: Some(format!("ntfs-{}", hex(&first[72..80]))) };
    }
    if &first[3..11] == b"EXFAT   " {
        return Found { label: None, serial: Some(format!("exfat-{:08x}", le32(&first, 100))) };
    }
    if &first[0..4] == b"XFSB" {
        return Found { label: Some(utf8(&first[108..120])), serial: Some(format!("xfs-{}", hex(&first[32..48]))) };
    }
    if &first[0..6] == b"LUKS\xba\xbe" {
        // the UUID is ASCII text; LUKS2 also has a label
        let label = (first[7] == 2).then(|| utf8(&first[24..72]));
        return Found { label, serial: Some(format!("luks-{}", utf8(&first[168..208]))) };
    }
    if let Some(s) = sectors(v, 2, 1).filter(|s| s[0x38..0x3A] == [0x53, 0xEF]) {
        return Found { label: Some(utf8(&s[0x78..0x88])), serial: Some(format!("ext-{}", hex(&s[0x68..0x78]))) };
    }
    // the whole 2048-byte descriptor: the creation time is at byte 813
    if let Some(s) = sectors(v, 64, 4).filter(|s| &s[1..6] == b"CD001" && s[0] == 1) {
        // no serial: the creation time is the closest thing
        let label = ascii(&s[40..72]);
        return Found { label: Some(label), serial: Some(format!("iso-{}", ascii(&s[813..829]))) };
    }
    if let Some(s) = sectors(v, 128, 2).filter(|s| &s[0x40..0x48] == b"_BHRfS_M") {
        return Found { label: Some(utf8(&s[0x12B..0x22B])), serial: Some(format!("btrfs-{}", hex(&s[0x20..0x30]))) };
    }
    Found::default()
}
