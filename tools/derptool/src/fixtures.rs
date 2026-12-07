//! derptool fixture <name> <dir> / derptool verify <name> <dir>: the test files the CI fills into mounted
//! images (replaces the inline Python scripts of .github/workflows/ci.yml). The bytes are the same as the
//! Python scripts wrote, including CPython's random.seed(n) / random.choice / random.randrange word text.
//!
//! fixture names: ntfs-files xfs-read xfs-write ext4-write btrfs-plain btrfs-zstd btrfs-lzo hfsplus-read
//! verify names:  xfs-verify ext4-verify

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

mod btrfs;
mod ext4;
mod hfsplus;
mod mt;
mod ntfs;
mod xfs;

pub(crate) type R<T> = Result<T, String>;

pub fn run(tool: &str, args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: derptool {tool} <name> <dir>");
        return 2;
    }
    let dir = Path::new(&args[1]);
    let r = if tool == "fixture" {
        match args[0].as_str() {
            "ntfs-files" => ntfs::ntfs_files(dir),
            "xfs-read" => xfs::xfs_read(dir),
            "xfs-write" => xfs::xfs_write(dir),
            "ext4-write" => ext4::ext4_write(dir),
            "btrfs-plain" => btrfs::btrfs_plain(dir),
            "btrfs-zstd" => btrfs::zstd(dir),
            "btrfs-lzo" => btrfs::lzo(dir),
            "hfsplus-read" => hfsplus::hfsplus_read(dir),
            n => Err(format!("unknown fixture {n}")),
        }
    } else {
        match args[0].as_str() {
            "xfs-verify" => xfs::xfs_verify(dir),
            "ext4-verify" => ext4::ext4_verify(dir),
            n => Err(format!("unknown verify name {n}")),
        }
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{tool} {}: {e}", args[0]);
            1
        }
    }
}

pub(crate) fn io<T>(r: std::io::Result<T>) -> R<T> {
    r.map_err(|e| e.to_string())
}

pub(crate) fn put(dir: &Path, name: &str, data: &[u8]) -> R<()> {
    io(fs::write(dir.join(name), data))
}

pub(crate) fn mkdir(dir: &Path, name: &str) -> R<()> {
    io(fs::create_dir(dir.join(name)))
}

pub(crate) fn range256(times: usize) -> Vec<u8> {
    (0..=255u8).collect::<Vec<u8>>().repeat(times)
}

#[cfg(unix)]
pub(crate) fn symlink(target: &str, link: &Path) -> R<()> {
    io(std::os::unix::fs::symlink(target, link))
}
#[cfg(not(unix))]
pub(crate) fn symlink(_target: &str, _link: &Path) -> R<()> {
    eprintln!("note: symbolic links need Unix, skipped");
    Ok(())
}

/// Two files written in turns, 4096 bytes per step, each step flushed to disk: many extents.
pub(crate) fn interleaved(dir: &Path, steps: usize, block: &mut dyn FnMut(usize, bool) -> Vec<u8>) -> R<()> {
    let mut a = io(File::create(dir.join("frag_a.bin")))?;
    let mut b = io(File::create(dir.join("frag_b.bin")))?;
    for i in 0..steps {
        io(a.write_all(&block(i, true)))?;
        io(a.sync_all())?;
        io(b.write_all(&block(i, false)))?;
        io(b.sync_all())?;
    }
    Ok(())
}

pub(crate) fn fill_dir(dir: &Path, sub: &str, count: usize, data: &[u8]) -> R<()> {
    for i in 0..count {
        put(dir, &format!("{sub}/file_with_a_rather_long_name_{i:05}"), data)?;
    }
    Ok(())
}
