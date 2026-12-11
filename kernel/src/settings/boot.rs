//! Where `derpos.conf` lives: in the root of the system volume DSystem if the boot disk has one (system.rs, #62),
//! else in the root of the EFI system partition the kernel was started from. The firmware told us that partition
//! before it left (`efi::BOOT_PART`: number, start, size, signature); it is found again among the partitions by
//! those. Only if the firmware gave no answer the first FAT32 volume with an `/EFI` folder is used, and the messages
//! say so. One place holds everything: no file is looked for on the other one.

use super::store::{self, FILE_NAME, Report};
use super::system;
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

static WRITING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// One writer of the system files at a time (two consoles, or the desktop and a console): each would mount the
/// volume with its own cache and free space map. Held while a writer mounts, writes and syncs; dropped at the end.
pub(crate) struct Writing;

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.store(false, core::sync::atomic::Ordering::Release);
    }
}

/// Takes the writer's turn, or says that another write runs (no waiting across disk I/O).
pub(crate) fn writing() -> Result<Writing, &'static str> {
    use core::sync::atomic::Ordering;
    match WRITING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed) {
        Ok(_) => Ok(Writing),
        Err(_) => Err("another save is being written, try again"),
    }
}

/// The volume with the settings file and how it was found: the system volume if there is one, else the boot
/// partition. A damaged system volume leaves the boot partition read-only. Writing is refused while a console has
/// the volume mounted (two drivers with two caches on one volume would destroy it).
pub(crate) fn boot_volume(writable: bool) -> Result<(Box<dyn FileSystem>, &'static str), &'static str> {
    match system::state() {
        system::State::Ready(v, _) => {
            if writable && crate::files::volume_in_use(&format!("d{}p{}", v.disk, v.number)) {
                return Err("DSystem is mounted (shell or explorer): unmount it first");
            }
            return match crate::derpfs::mount(&v, writable) {
                Ok(Some(fs)) => Ok((fs, "the system volume DSystem")),
                Ok(None) => Err("the system volume DSystem is gone"),
                Err(e) => Err(e),
            };
        }
        system::State::Damaged(..) if writable => return Err(system::DAMAGED),
        _ => {}
    }
    if writable && boot_partition().is_some_and(|v| crate::files::volume_in_use(&format!("d{}p{}", v.disk, v.number))) {
        return Err("the boot partition is mounted (shell or explorer): unmount it first");
    }
    esp_volume(writable)
}

/// Does the boot partition hold a `derpos.conf` (shown when the system volume makes it unused)?
pub fn esp_has_settings() -> bool {
    esp_volume(false).is_ok_and(|(mut fs, _)| fs.stat(&format!("/{FILE_NAME}")).is_ok())
}

/// The EFI system partition the kernel was started from (the old layout, and the fallback).
pub(crate) fn esp_volume(writable: bool) -> Result<(Box<dyn FileSystem>, &'static str), &'static str> {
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
    match system::state() {
        system::State::Ready(v, _) => {
            return format!("/{FILE_NAME} on the system volume DSystem (d{}p{})", v.disk, v.number);
        }
        system::State::Damaged(id, why) => {
            return format!(
                "nowhere: the system volume DSystem ({id}) cannot be used ({why}); read from the boot partition, not saved"
            );
        }
        system::State::Absent => {}
    }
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
    let _turn = writing()?;
    let (mut fs, _) = boot_volume(true)?;
    fs.write_file(&format!("/{name}"), data)?;
    fs.sync()
}

/// Writes a small file that the firmware stage reads (the stored resolution): it can only read the boot partition,
/// so this goes there also when the system volume DSystem holds everything else.
pub fn write_firmware_file(name: &str, data: &[u8]) -> Result<(), &'static str> {
    if boot_partition().is_some_and(|v| crate::files::volume_in_use(&format!("d{}p{}", v.disk, v.number))) {
        return Err("the boot partition is mounted (shell or explorer): unmount it first");
    }
    let _turn = writing()?;
    let (mut fs, _) = esp_volume(true)?;
    fs.write_file(&format!("/{name}"), data)?;
    fs.sync()
}

/// Writes the settings to `/derpos.conf` on the boot volume, keeping the comments and unknown lines of the file
/// that is there. Needs a writable volume and none mounted by the shell (two mounts of one volume would corrupt
/// it): the caller checks that. Returns where it was written.
pub fn save_boot_volume() -> Result<&'static str, &'static str> {
    let _turn = writing()?;
    let (mut fs, how) = boot_volume(true)?;
    let path = format!("/{FILE_NAME}");
    let old = fs.read_file(&path).ok().filter(|d| d.len() <= store::MAX_BYTES);
    let now = super::get();
    let text = match old {
        Some(old) => store::merge_text(&String::from_utf8_lossy(&old), &now),
        None => store::to_text(&now),
    };
    // in place on FAT: a new cluster chain would leave the old settings in the freed clusters (#70)
    crate::session::persist::write_in_place(fs.as_mut(), &path, text.as_bytes())?;
    fs.sync()?;
    super::mark_saved_all();
    Ok(how)
}

/// True on the very first start: the boot volume can be written (so that what the user chooses can be kept) and has
/// no settings file yet. A read-only or non-FAT32 boot volume never asks.
pub fn needs_first_setup() -> bool {
    boot_volume(true).is_ok_and(|(mut fs, _)| fs.read_file(&format!("/{FILE_NAME}")).is_err())
}
