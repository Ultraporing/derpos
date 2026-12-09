//! `derptool bootstick <img> <BOOTX64.EFI>`: a disk image that DerpOS boots from and can write to, for `run.bat`.
//! A new image is `mkdisk`'s plus `/EFI/BOOT/BOOTX64.EFI`, which gets a fixed place and size (padded with zeros).
//! An existing image only has that place overwritten, so `derpos.conf` and other files stay.
//! A third argument (`-`: none) is a one sector file that a new image gets as `/autorun.txt`; a fourth, `log`, gives it the
//! empty `/log.bin` that a `readonly` kernel writes into. `drivers=<folder>` (after those) gives a new image a
//! `/DRIVERS` folder with the files of the folder (8.3 names, at most 14), for the signed driver modules.

use super::common::*;
use super::mkdisk::{self, FAT_START_LBA, SECTOR};
use std::io::{Seek, SeekFrom, Write};

const KERNEL_BYTES: usize = 16 << 20;
/// Clusters (one sector each) that `mkdisk` leaves free: EFI, EFI/BOOT, then the kernel.
const EFI_DIR: usize = 100;
const BOOT_DIR: usize = 101;
const KERNEL: usize = 102;
const LOG: usize = KERNEL + KERNEL_BYTES / SECTOR;
const LOG_BYTES: usize = 256 << 10;
/// The folder of driver modules: its directory sector, then the files one after the other.
const DRIVERS: usize = LOG + LOG_BYTES / SECTOR;

fn offset(cluster: usize) -> usize {
    (FAT_START_LBA + mkdisk::DATA + cluster - 2) * SECTOR
}

/// Adds the two folders and the empty kernel file to a fresh `mkdisk` image.
fn add_kernel_file(img: &mut [u8]) -> R<()> {
    let clusters = KERNEL_BYTES / SECTOR;
    for fat in 0..mkdisk::FATS {
        let table = (FAT_START_LBA + mkdisk::RESERVED + fat * mkdisk::FATSZ) * SECTOR;
        for cluster in [EFI_DIR, BOOT_DIR].into_iter().chain(KERNEL..KERNEL + clusters) {
            let last = cluster < KERNEL || cluster == KERNEL + clusters - 1;
            p32(img, table + cluster * 4, if last { 0x0FFF_FFFF } else { cluster as u32 + 1 });
        }
    }
    let root = offset(2);
    let free = (0..SECTOR / 32).map(|i| root + i * 32).find(|&at| img[at] == 0).ok_or("the root directory is full")?;
    put(img, free, &mkdisk::dirent(b"EFI        ", 0x10, EFI_DIR as u32, 0));
    let folder = |img: &mut [u8], own: usize, parent: usize, child: [u8; 32]| {
        let at = offset(own);
        put(img, at, &mkdisk::dirent(b".          ", 0x10, own as u32, 0));
        put(img, at + 32, &mkdisk::dirent(b"..         ", 0x10, parent as u32, 0));
        put(img, at + 64, &child);
    };
    folder(img, EFI_DIR, 0, mkdisk::dirent(b"BOOT       ", 0x10, BOOT_DIR as u32, 0));
    let kernel = mkdisk::dirent(b"BOOTX64 EFI", 0x20, KERNEL as u32, KERNEL_BYTES as u32);
    folder(img, BOOT_DIR, EFI_DIR, kernel);
    Ok(())
}

/// A `/log.bin` of zeros in one piece behind the kernel.
fn add_log_file(img: &mut [u8]) -> R<()> {
    let clusters = LOG_BYTES / SECTOR;
    for fat in 0..mkdisk::FATS {
        let table = (FAT_START_LBA + mkdisk::RESERVED + fat * mkdisk::FATSZ) * SECTOR;
        for cluster in LOG..LOG + clusters {
            let next = if cluster == LOG + clusters - 1 { 0x0FFF_FFFF } else { cluster as u32 + 1 };
            p32(img, table + cluster * 4, next);
        }
    }
    let root = offset(2);
    let free = (0..SECTOR / 32).map(|i| root + i * 32).find(|&at| img[at] == 0).ok_or("the root directory is full")?;
    put(img, free, &mkdisk::dirent(b"LOG     BIN", 0x20, LOG as u32, LOG_BYTES as u32));
    Ok(())
}

/// `/DRIVERS` with the files of `dir`, in the clusters behind the log.
fn add_drivers(img: &mut [u8], dir: &str) -> R<()> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in io(std::fs::read_dir(dir))?.flatten() {
        files.push((entry.file_name().to_string_lossy().to_uppercase(), read_file(&entry.path().to_string_lossy())?));
    }
    files.sort();
    if files.len() > 14 {
        return Err(format!("{dir}: more than 14 files"));
    }
    let mut cluster = DRIVERS + 1;
    let mut entries =
        vec![mkdisk::dirent(b".          ", 0x10, DRIVERS as u32, 0), mkdisk::dirent(b"..         ", 0x10, 0, 0)];
    let mut chains = vec![(DRIVERS, 1)];
    for (name, data) in &files {
        let (stem, ext) = name.split_once('.').unwrap_or((name, ""));
        if stem.is_empty() || stem.len() > 8 || ext.len() > 3 || !name.is_ascii() {
            return Err(format!("{name}: not an 8.3 name"));
        }
        let short = format!("{stem:<8}{ext:<3}");
        let sectors = data.len().div_ceil(SECTOR).max(1);
        entries.push(mkdisk::dirent(short.as_bytes(), 0x20, cluster as u32, data.len() as u32));
        put(img, offset(cluster), data);
        chains.push((cluster, sectors));
        cluster += sectors;
    }
    for fat in 0..mkdisk::FATS {
        let table = (FAT_START_LBA + mkdisk::RESERVED + fat * mkdisk::FATSZ) * SECTOR;
        for &(first, sectors) in &chains {
            for c in first..first + sectors {
                p32(img, table + c * 4, if c == first + sectors - 1 { 0x0FFF_FFFF } else { c as u32 + 1 });
            }
        }
    }
    for (n, entry) in entries.iter().enumerate() {
        put(img, offset(DRIVERS) + n * 32, entry);
    }
    let root = offset(2);
    let free = (0..SECTOR / 32).map(|i| root + i * 32).find(|&at| img[at] == 0).ok_or("the root directory is full")?;
    put(img, free, &mkdisk::dirent(b"DRIVERS    ", 0x10, DRIVERS as u32, 0));
    Ok(())
}

pub fn run(args: &[String]) -> R<i32> {
    let [path, efi, rest @ ..] = args else { return Err("usage: bootstick <img> <BOOTX64.EFI> [autorun]".into()) };
    let mut extra = Vec::new();
    if let Some(file) = rest.first().filter(|f| *f != "-") {
        let text = read_file(file)?;
        if text.len() > SECTOR {
            return Err(format!("{file}: more than {SECTOR} bytes"));
        }
        extra.push(("autorun.txt".to_string(), text));
    }
    let mut kernel = read_file(efi)?;
    if kernel.len() > KERNEL_BYTES {
        return Err(format!("{efi}: larger than the {KERNEL_BYTES} bytes the stick has for it"));
    }
    kernel.resize(KERNEL_BYTES, 0);
    if !std::path::Path::new(path).exists() {
        mkdisk::create(path, &extra)?;
        let mut img = read_file(path)?;
        add_kernel_file(&mut img)?;
        if rest.get(1).is_some_and(|word| word == "log") {
            add_log_file(&mut img)?;
        }
        if let Some(dir) = rest.iter().find_map(|word| word.strip_prefix("drivers=")) {
            add_drivers(&mut img, dir)?;
        }
        io(std::fs::write(path, img))?;
    }
    let mut file = io(std::fs::OpenOptions::new().read(true).write(true).open(path))?;
    let entry = read_file(path)?.get(offset(BOOT_DIR) + 64..offset(BOOT_DIR) + 75).map(<[u8]>::to_vec);
    if entry.as_deref() != Some(b"BOOTX64 EFI") {
        return Err(format!("{path}: not made by bootstick; delete it to get a new one"));
    }
    io(file.seek(SeekFrom::Start(offset(KERNEL) as u64)))?;
    io(file.write_all(&kernel))?;
    Ok(0)
}
