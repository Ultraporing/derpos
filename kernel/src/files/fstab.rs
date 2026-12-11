//! The mounts of an installed Linux (#74): `/etc/fstab` names, per mount point, the volume by `PARTUUID=`, `UUID=`
//! or `LABEL=` (the file is untrusted: bounded, and a name that no volume has is skipped).

use alloc::string::String;
use alloc::vec::Vec;

/// An fstab is a few KiB; more than this is not read.
pub const FSTAB_MAX: usize = 64 * 1024;
const MOUNTS_MAX: usize = 64;

/// What a volume can be called in an fstab.
pub struct SpecKey {
    pub id: String,
    /// The GPT partition GUID as text (lower case).
    pub partuuid: Option<String>,
    /// The file system serial as `label.rs` reads it: `ext-<hex>`, `btrfs-<hex>`, `xfs-<hex>`, `fat-<hex>`, `ntfs-<hex>`.
    pub serial: Option<String>,
    pub label: Option<String>,
}

/// Only the digits of a UUID, lower case: `1234-ABCD` and `1234abcd` are the same.
fn digits(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_lowercase()).collect()
}

fn matches(spec: &str, key: &SpecKey) -> bool {
    if let Some(p) = spec.strip_prefix("PARTUUID=") {
        return key.partuuid.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(p.trim_matches('"')));
    }
    if let Some(u) = spec.strip_prefix("UUID=") {
        let want = digits(u.trim_matches('"'));
        let have = key.serial.as_deref().and_then(|s| s.split_once('-')).map(|(_, hex)| digits(hex));
        return want.len() >= 8 && have.as_deref() == Some(want.as_str());
    }
    if let Some(l) = spec.strip_prefix("LABEL=") {
        return key.label.as_deref().is_some_and(|k| !k.is_empty() && k == l.trim_matches('"'));
    }
    false
}

/// A mount point as printable ASCII (`\040` is a space in fstab), or `None` if it is not a plain absolute path.
fn mount_point(raw: &str) -> Option<String> {
    let point = raw.replace("\\040", " ");
    let plain = point.starts_with('/') && point.len() <= 64 && point.bytes().all(|b| (b' '..=b'~').contains(&b));
    plain.then_some(point)
}

/// The mount points of `text` and the volume each one is on, in file order; a point is listed once.
pub fn mounts(text: &str, volumes: &[SpecKey]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for line in text.lines().take(2000) {
        let mut fields = line.split_whitespace();
        let (Some(spec), Some(point)) = (fields.next(), fields.next()) else { continue };
        if spec.starts_with('#') || found.len() >= MOUNTS_MAX {
            continue;
        }
        let (Some(point), Some(volume)) = (mount_point(point), volumes.iter().find(|v| matches(spec, v))) else {
            continue;
        };
        if !found.iter().any(|(p, _)| *p == point) {
            found.push((point, volume.id.clone()));
        }
    }
    found
}

pub fn selftest() -> bool {
    let volumes = [
        SpecKey {
            id: String::from("d0p1"),
            partuuid: Some(String::from("0a1b2c3d-0000-4000-8000-000000000001")),
            serial: Some(String::from("fat-abcd1234")),
            label: None,
        },
        SpecKey {
            id: String::from("d0p2"),
            partuuid: None,
            serial: Some(String::from("ext-0123456789abcdef0123456789abcdef")),
            label: Some(String::from("data")),
        },
    ];
    let text = "# comment\n\
        UUID=ABCD-1234 /boot/efi vfat defaults 0 2\n\
        UUID=01234567-89ab-cdef-0123-456789ABCDEF / ext4 rw 0 1\n\
        LABEL=data /my\\040data ext4 defaults 0 0\n\
        PARTUUID=0A1B2C3D-0000-4000-8000-000000000001 /efi2 vfat defaults 0 0\n\
        UUID=ffffffff-ffff-ffff-ffff-ffffffffffff /gone ext4 defaults 0 0\n\
        UUID=ABCD-1234 relative vfat defaults 0 0\n\
        UUID=ABCD-1234 /boot/efi vfat defaults 0 2\n\
        UUID=12 /short ext4 defaults 0 0\n\
        tmpfs /tmp tmpfs defaults 0 0\n";
    let m = mounts(text, &volumes);
    let shown: Vec<String> = m.iter().map(|(p, id)| alloc::format!("{p}={id}")).collect();
    shown == ["/boot/efi=d0p1", "/=d0p2", "/my data=d0p2", "/efi2=d0p1"]
}
