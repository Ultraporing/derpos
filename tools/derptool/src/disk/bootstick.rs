//! `derptool bootstick <img> <BOOTX64.EFI>`: a disk image that DerpOS boots from and can write to, for `run.bat`
//! and real sticks, in the layout of `sysdisk` (system.rs): an ESP with only `/EFI/BOOT/BOOTX64.EFI`, which gets a
//! fixed place and size (padded with zeros), and the DerpFS system volume DSystem.
//! An existing image only has that place overwritten, so settings and files stay (also an image of the old layout).
//! A third argument (`-`: none) is a file that a new image gets as `/autorun.txt` on DSystem; a fourth, `log`, gives
//! the ESP the empty `/log.bin` that a `readonly` kernel writes into. `drivers=<folder>` puts the files of the
//! folder into `/drivers/` of DSystem, `size=<MiB>` sets the size of DSystem. `layout=old` makes an install as
//! before #62 instead, everything on the ESP (8.3 names, at most 14 drivers).

use super::common::*;
use super::mkdisk::{self, FAT_START_LBA, SECTOR};
use super::system::SYSTEM_NAME;
use std::io::{Read, Seek, SeekFrom, Write};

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

/// What a new image gets.
#[derive(Default)]
pub struct Plan {
    /// `HOSTFILE=/path` on DSystem.
    pub files: Vec<String>,
    drivers: Option<String>,
    /// DSystem in MiB; 0: the default (a 96 MiB disk).
    system_mib: usize,
    log: bool,
    /// Everything on the ESP, as installs before #62 (for testing `install --migrate`).
    old: bool,
}

const SYSTEM_MIB: usize = 30;

impl Plan {
    /// `size=`, `drivers=` and `layout=old`; false for another word.
    pub fn option(&mut self, word: &str) -> R<bool> {
        if let Some(mib) = word.strip_prefix("size=") {
            let mib = mib.parse().ok().filter(|m| (8..=65536).contains(m));
            self.system_mib = mib.ok_or_else(|| format!("{word}: 8 to 65536 MiB"))?;
        } else if let Some(dir) = word.strip_prefix("drivers=") {
            self.drivers = Some(dir.into());
        } else if word == "layout=old" {
            self.old = true;
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

/// The loader-only ESP and an empty DSystem partition behind it.
fn create_system_disk(path: &str, plan: &Plan) -> R<()> {
    let mib = if plan.system_mib == 0 { SYSTEM_MIB } else { plan.system_mib };
    let total = mkdisk::LINUX_START + (mib + 1) * 2048;
    let mut img = vec![0u8; mkdisk::LINUX_START * SECTOR];
    let (head, tail) = mkdisk::gpt(
        total,
        &[
            (Uuid::parse(GPT_ESP), FAT_START_LBA, mkdisk::FAT_SECTORS_TOTAL, "EFI system partition"),
            (Uuid::parse(GPT_DERPFS), mkdisk::LINUX_START, mib * 2048, SYSTEM_NAME),
        ],
    );
    put(&mut img, 0, &head);
    mkdisk::fat32_boot_sectors(&mut img);
    for fat in 0..mkdisk::FATS {
        let table = (FAT_START_LBA + mkdisk::RESERVED + fat * mkdisk::FATSZ) * SECTOR;
        for (cluster, next) in [0x0FFF_FFF8, 0x0FFF_FFFF, 0x0FFF_FFFF].into_iter().enumerate() {
            p32(&mut img, table + cluster * 4, next);
        }
    }
    add_kernel_file(&mut img)?;
    if plan.log {
        add_log_file(&mut img)?;
    }
    let mut file = io(std::fs::OpenOptions::new().write(true).create_new(true).open(path))?;
    io(file.write_all(&img))?;
    io(file.set_len((total * SECTOR) as u64))?;
    io(file.seek(SeekFrom::Start(((total - 33) * SECTOR) as u64)))?;
    io(file.write_all(&tail))
}

fn format_system(path: &str, plan: &Plan) -> R<()> {
    let mut args: Vec<String> = ["format", path, "2", "--label", SYSTEM_NAME].map(String::from).to_vec();
    let mut add = |file: String| args.extend(["--add".to_string(), file]);
    if let Some(dir) = &plan.drivers {
        let mut names: Vec<_> = io(std::fs::read_dir(dir))?.flatten().filter(|e| e.path().is_file()).collect();
        names.sort_by_key(|e| e.file_name());
        for entry in names {
            add(format!("{}=/drivers/{}", entry.path().display(), entry.file_name().to_string_lossy()));
        }
    }
    plan.files.iter().for_each(|f| add(f.clone()));
    super::mkderpfs::run(&args).map(drop)
}

fn create_old_disk(path: &str, plan: &Plan) -> R<()> {
    let mut extra = Vec::new();
    for file in &plan.files {
        let (host, name) = file.split_once("=/").ok_or_else(|| format!("{file}: expected HOSTFILE=/path"))?;
        extra.push((name.to_string(), read_file(host)?));
    }
    mkdisk::create(path, &extra)?;
    let mut img = read_file(path)?;
    add_kernel_file(&mut img)?;
    if plan.log {
        add_log_file(&mut img)?;
    }
    if let Some(dir) = &plan.drivers {
        add_drivers(&mut img, dir)?;
    }
    io(std::fs::write(path, img))
}

/// Makes `path` if it is not there, else only replaces its kernel. True if it was made.
pub fn install(path: &str, efi: &str, plan: &Plan) -> R<bool> {
    let mut kernel = read_file(efi)?;
    if kernel.len() > KERNEL_BYTES {
        return Err(format!("{efi}: larger than the {KERNEL_BYTES} bytes the stick has for it"));
    }
    kernel.resize(KERNEL_BYTES, 0);
    let fresh = !std::path::Path::new(path).exists();
    if fresh {
        let made = if plan.old {
            create_old_disk(path, plan)
        } else {
            create_system_disk(path, plan).and_then(|()| format_system(path, plan))
        };
        if let Err(e) = made {
            let _ = std::fs::remove_file(path); // half an install is no install
            return Err(e);
        }
    }
    let mut file = io(std::fs::OpenOptions::new().read(true).write(true).open(path))?;
    let mut entry = [0u8; 11];
    io(file.seek(SeekFrom::Start(offset(BOOT_DIR) as u64 + 64)))?;
    if file.read_exact(&mut entry).is_err() || &entry != b"BOOTX64 EFI" {
        return Err(format!("{path}: not made by bootstick; delete it to get a new one"));
    }
    io(file.seek(SeekFrom::Start(offset(KERNEL) as u64)))?;
    io(file.write_all(&kernel))?;
    Ok(fresh)
}

pub fn run(args: &[String]) -> R<i32> {
    let [path, efi, rest @ ..] = args else {
        return Err("usage: bootstick <img> <BOOTX64.EFI> [autorun|-] [log] [size=<MiB>] [drivers=<folder>]".into());
    };
    let mut plan = Plan::default();
    let mut words = Vec::new();
    for word in rest {
        if !plan.option(word)? {
            words.push(word);
        }
    }
    if let Some(file) = words.first().filter(|f| f.as_str() != "-") {
        plan.files.push(format!("{file}=/autorun.txt"));
    }
    plan.log = words.get(1).is_some_and(|word| word.as_str() == "log");
    install(path, efi, &plan)?;
    Ok(0)
}
