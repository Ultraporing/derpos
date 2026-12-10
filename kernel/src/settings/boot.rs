//! Where `derpos.conf` lives: in the root of the EFI system partition the kernel was started from. The
//! firmware told us that partition before it left (`efi::BOOT_PART`: number, start, size, signature); it is
//! found again among the partitions by those. Only if the firmware gave no answer the first FAT32 volume with
//! an `/EFI` folder is used, and the messages say so.

use super::store::{self, FILE_NAME, Report};
use crate::fs::FileSystem;
use crate::part::{self, Volume};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

fn is_boot_partition(v: &Volume, p: &crate::efi::BootPart) -> bool {
    let start_ok = p.start == v.start() || p.start.checked_mul(8) == Some(v.start()); // 512 or 4096 byte sectors
    let signature_ok = match p.signature_type {
        2 => v.unique == p.signature,
        1 => v.unique[..4] == p.signature[..4],
        _ => true,
    };
    v.number as u64 == p.number as u64 && start_ok && signature_ok
}

/// Is `v` the partition the kernel was started from? False when the firmware did not say.
pub fn is_boot(v: &Volume) -> bool {
    crate::efi::BOOT_PART.lock().is_some_and(|boot| is_boot_partition(v, &boot))
}

/// The partition the kernel was started from, if the firmware named it and it is found again.
pub fn boot_partition() -> Option<Volume> {
    let boot = (*crate::efi::BOOT_PART.lock())?;
    part::scan().into_iter().find(|v| is_boot_partition(v, &boot))
}

/// The volume with the settings file and how it was found.
pub(crate) fn boot_volume(writable: bool) -> Result<(Box<dyn FileSystem>, &'static str), &'static str> {
    let volumes = part::scan();
    if let Some(boot) = *crate::efi::BOOT_PART.lock() {
        let Some(volume) = volumes.iter().find(|v| is_boot_partition(v, &boot)) else {
            return Err(
                "the partition the kernel was started from was not found (no driver for its disk, or it is gone)",
            );
        };
        return match crate::fat32::mount(volume, writable) {
            Ok(Some(fs)) => Ok((fs, "the boot partition")),
            Ok(None) => Err("the boot partition is not FAT32 (the settings file needs FAT32)"),
            Err(e) => Err(e),
        };
    }
    for volume in &volumes {
        if let Ok(Some(mut fs)) = crate::fat32::mount(volume, writable) {
            if fs.list("/EFI").is_ok() {
                return Ok((fs, "a FAT32 volume with an /EFI folder (the boot partition is unknown)"));
            }
        }
    }
    Err("no FAT32 boot volume found")
}

/// Where the settings are stored, as a sentence.
pub fn location() -> String {
    match *crate::efi::BOOT_PART.lock() {
        Some(p) => format!("/{FILE_NAME} on the boot partition (partition {} of its disk)", p.number),
        None => format!("/{FILE_NAME} on the first FAT32 volume with an /EFI folder (boot partition unknown)"),
    }
}

/// Reads `/derpos.conf` from the boot volume (read only) and applies it. `Ok(None)`: there is no file.
/// Call it while no volume is mounted by the shell.
pub fn load_boot_volume() -> Result<Option<Report>, &'static str> {
    let (mut fs, _) = boot_volume(false)?;
    match fs.read_file(&format!("/{FILE_NAME}")) {
        Ok(data) => store::load_text(&data).map(Some),
        Err(_) => Ok(None),
    }
}

/// A small file of the boot volume, if there is one.
pub fn read_boot_file(name: &str) -> Option<alloc::vec::Vec<u8>> {
    let (mut fs, _) = boot_volume(false).ok()?;
    fs.read_file(&format!("/{name}")).ok()
}

/// Writes a small file to the boot volume. The same conditions as for `save_boot_volume`.
pub fn write_boot_file(name: &str, data: &[u8]) -> Result<(), &'static str> {
    let (mut fs, _) = boot_volume(true)?;
    fs.write_file(&format!("/{name}"), data)?;
    fs.sync()
}

/// Writes the settings to `/derpos.conf` on the boot volume, keeping the comments and unknown lines of the file
/// that is there. Needs a writable volume and none mounted by the shell (two mounts of one volume would corrupt
/// it): the caller checks that. Returns where it was written.
pub fn save_boot_volume() -> Result<&'static str, &'static str> {
    let (mut fs, how) = boot_volume(true)?;
    let path = format!("/{FILE_NAME}");
    let old = fs.read_file(&path).ok().filter(|d| d.len() <= store::MAX_BYTES);
    let now = super::get();
    let text = match old {
        Some(old) => store::merge_text(&String::from_utf8_lossy(&old), &now),
        None => store::to_text(&now),
    };
    fs.write_file(&path, text.as_bytes())?;
    fs.sync()?;
    super::mark_saved_all();
    Ok(how)
}

/// True on the very first start: the boot volume can be written (so that what the user chooses can be kept) and has
/// no settings file yet. A read-only or non-FAT32 boot volume never asks.
pub fn needs_first_setup() -> bool {
    boot_volume(true).is_ok_and(|(mut fs, _)| fs.read_file(&format!("/{FILE_NAME}")).is_err())
}
