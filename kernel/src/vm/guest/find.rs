//! Which files of an installed Linux boot it: the newest kernel of a folder with its initial RAM disk, and the mount
//! options of its root from `fstab`. Names and text come from a foreign disk. Uses nothing of the kernel, so
//! `derptool` tests it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest name of a kernel or RAM disk that is taken.
const NAME_MAX: usize = 128;

/// The order of versions: runs of digits count as numbers ("10" after "9").
fn version_key(text: &str) -> Vec<(u64, u8)> {
    let mut out = Vec::new();
    let mut number = None::<u64>;
    for b in text.bytes() {
        if b.is_ascii_digit() {
            number = Some(number.unwrap_or(0).saturating_mul(10).saturating_add(u64::from(b - b'0')));
        } else {
            if let Some(n) = number.take() {
                out.push((n, 0));
            }
            // a release candidate ("~rc1", "-rc1") is not told apart from its release
            out.push((0, b));
        }
    }
    if let Some(n) = number {
        out.push((n, 0));
    }
    out
}

/// The kernel and RAM disk (which may be missing) among the file names of a folder: the newest kernel that has a RAM
/// disk, else the newest kernel. Rescue kernels and backups are left alone.
pub fn choose<'a>(names: &[&'a str]) -> Option<(&'a str, Option<&'a str>)> {
    let plain = |n: &str| n.len() <= NAME_MAX && n.bytes().all(|b| b.is_ascii_graphic());
    let skip = |s: &str| ["rescue", ".old", ".bak", ".hmac", ".signed", ".dpkg"].iter().any(|w| s.contains(w));
    let ram_disk = |suffix: &str| {
        let tries = [
            format!("initrd.img{suffix}"),
            format!("initramfs{suffix}.img"),
            format!("initramfs{suffix}"),
            format!("initrd{suffix}"),
            format!("initrd{suffix}.img"),
        ];
        tries.iter().find_map(|t| names.iter().copied().find(|n| n.eq_ignore_ascii_case(t)))
    };
    names
        .iter()
        .copied()
        .filter_map(|name| {
            let start = name.get(..7).filter(|p| p.eq_ignore_ascii_case("vmlinuz"))?;
            let suffix = &name[start.len()..];
            let fits = plain(name) && (suffix.is_empty() || suffix.starts_with('-')) && !skip(suffix);
            fits.then(|| (name, ram_disk(suffix), version_key(suffix)))
        })
        .max_by(|a, b| (a.1.is_some(), &a.2).cmp(&(b.1.is_some(), &b.2)))
        .map(|(kernel, disk, _)| (kernel, disk))
}

/// The `subvol=` of the root line of `fstab` (btrfs): the kernel needs it as `rootflags`.
pub fn root_flags(fstab: &str) -> Option<String> {
    let line = fstab.lines().take(256).find(|l| {
        let mut words = l.split_ascii_whitespace();
        words.next().is_some_and(|w| !w.starts_with('#')) && words.next() == Some("/")
    })?;
    let options = line.split_ascii_whitespace().nth(3)?;
    let subvolume = options.split(',').find_map(|o| o.strip_prefix("subvol="))?;
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"@/_.-".contains(&b);
    (!subvolume.is_empty() && subvolume.len() <= 64 && subvolume.bytes().all(safe))
        .then(|| format!("rootflags=subvol={subvolume}"))
}
