//! Mounting for the shell and the desktop's file explorer: one code path (`mount_volume`), plus a look at what
//! each volume holds without keeping it mounted. A foreign disk is hostile input: the default is read-only.

use super::{DRIVERS, Files};
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Why a volume could not be mounted.
pub struct MountError {
    /// The driver that recognized the volume but refused it.
    pub driver: Option<&'static str>,
    /// What the volume is, if it is a known container or file system that DerpOS cannot read.
    pub identified: Option<&'static str>,
    pub reason: &'static str,
}

impl MountError {
    /// One line for a message box.
    pub fn message(&self) -> String {
        match (self.driver, self.identified) {
            (Some(driver), _) => format!("{driver}: {}", self.reason),
            (None, Some(what)) => String::from(what),
            (None, None) => String::from(self.reason),
        }
    }
}

/// What a volume looks like to the file explorer.
pub struct Place {
    /// The id (`d1p2`): what the explorer passes to `mount_volume` and the traces show.
    pub name: String,
    /// The name people see (alias, label, DBoot or the id) and where it comes from.
    pub title: String,
    pub ident: super::names::Ident,
    pub mib: u64,
    pub kind: &'static str,
    /// The file system (or container) found, "unknown" if nothing.
    pub fs: &'static str,
    /// Set when the volume cannot be mounted: the reason.
    pub refusal: Option<&'static str>,
    /// A LUKS volume: `Some(false)` while locked, `Some(true)` when unlocked (the decrypted view).
    pub encrypted: Option<bool>,
}

/// APFS is told by an exact magic in the first sector: when its driver refuses such a volume, no later one may mount
/// what an older file system left on it.
fn refusal_is_final(driver: &str) -> bool {
    driver == "APFS"
}

impl Files {
    /// The volume that is mounted and whether it is writable.
    pub fn mounted_volume(&self) -> Option<(&str, bool)> {
        self.mounted_volume.as_ref().map(|(name, writable)| (name.as_str(), *writable))
    }

    /// If the medium of the mounted volume (optical disc, floppy) was changed or taken out, the file system is
    /// dropped without writing a byte: whatever it still holds in memory belongs to the old medium. True if so.
    /// A terminal's volume that the desktop has unmounted (shared.rs) is let go here the same way.
    pub fn drop_stale(&mut self) -> bool {
        let gone = self.mounted.as_ref().is_some_and(|fs| fs.gone());
        let changed = self
            .medium
            .is_some_and(|(disk, medium)| crate::block::devices().get(disk).and_then(|d| d.medium()) != Some(medium));
        if !gone && !changed {
            return false;
        }
        let (name, writable) = self.mounted_volume.take().unwrap_or_default();
        if let Some(fs) = self.mounted.take() {
            let _ = fs.close(false); // nothing is written to another medium; the claim goes after this
        }
        super::claims::release_one(&name);
        self.prune_points();
        self.mounted_boot = false;
        self.medium = None;
        self.cwd = String::from("/");
        if gone {
            println!("{name}: unmounted by the desktop");
        } else {
            println!(
                "{name}: the medium was changed or removed, unmounted{}",
                if writable { " (unwritten data is lost)" } else { "" }
            );
        }
        // a command may be halfway through: it must not go on on another volume, so the volumes held in the
        // background are written back and unmounted too instead of one taking over
        if !self.held.is_empty() {
            match self.unmount_held() {
                Ok(()) => println!("the other mounted volumes were written back and unmounted"),
                Err(e) => println!("the other mounted volumes were unmounted; writing back failed: {e}"),
            }
            self.prune_points();
        }
        true
    }

    /// Ejects the medium of a drive (`eject d1`, or a volume's name): a volume mounted from it is unmounted first.
    /// The drive the system started from is refused.
    pub fn eject(&mut self, drive: &str) -> Result<(), &'static str> {
        let by_name = self.find_volume(drive).ok().map(|at| self.volumes[at].disk);
        let number = by_name.or_else(|| {
            drive.strip_prefix('d').and_then(|r| r.split('p').next()).and_then(|n| n.parse::<usize>().ok())
        });
        let device = number.and_then(|n| crate::block::devices().get(n).cloned()).ok_or("no such drive (see lsblk)")?;
        let boot = self.idents().iter().map(|i| i.holds_system()).collect::<alloc::vec::Vec<bool>>();
        let boot_disk = boot.iter().zip(&self.volumes).any(|(b, v)| *b && Some(v.disk) == number);
        if boot_disk {
            return Err("the system was started from this drive: it cannot be ejected");
        }
        // a volume of the drive mounted anywhere on this console: everything is written back and unmounted
        let on_disk = |id: &String| id.strip_prefix('d').and_then(|r| r.split('p').next()?.parse::<usize>().ok());
        let on_it = self.mounted_list().iter().any(|(id, ..)| on_disk(id) == number);
        if on_it {
            self.unmount()?;
        }
        device.eject()?;
        println!("{drive}: ejected");
        Ok(())
    }

    /// Mounts a volume of `lsblk` (replacing the current one; one held in the background becomes current without
    /// a new mount) and returns the file system's name. Shell `mount` and the explorer both go through here.
    pub fn mount_volume(&mut self, name: &str, writable: bool) -> Result<&'static str, MountError> {
        let result = match self.volume_id(name) {
            Ok(id) => self.keeping_points(&id, |files| files.mount_replacing(name, writable)).0,
            Err(_) => self.mount_replacing(name, writable), // says why
        };
        if result.is_err() {
            self.promote(); // the current one may be gone: another mounted volume takes over
        }
        result
    }

    fn mount_replacing(&mut self, name: &str, writable: bool) -> Result<&'static str, MountError> {
        let known = |reason| MountError { driver: None, identified: None, reason };
        let id = self.volume_id(name).map_err(known)?;
        if let Some(switched) = self.switch_to(&id, writable) {
            return switched.map_err(known);
        }
        let at = self.find_volume(name).map_err(known)?;
        let (volume, boot) = (self.volumes[at].clone(), self.idents().get(at).is_some_and(|i| i.holds_system()));
        let name = format!("d{}p{}", volume.disk, volume.number);
        // an encrypted or foreign container is never handed to a driver, even if its first sectors look like one
        if let Some(what) = volume.foreign() {
            return Err(MountError {
                driver: None,
                identified: Some(what),
                reason: "no supported filesystem (DerpFS, FAT32, exFAT, ext4, NTFS, XFS, btrfs, HFS+, APFS)",
            });
        }
        self.unmount_current_only().map_err(known)?;
        super::claims::claim(&name, writable).map_err(known)?;
        let mut error = MountError {
            driver: None,
            identified: None,
            reason: "no supported filesystem (DerpFS, FAT32, exFAT, ext4, NTFS, XFS, btrfs, HFS+, APFS)",
        };
        for (driver, mount) in DRIVERS {
            match mount(&volume, writable) {
                Ok(Some(fs)) => {
                    let fs_name = fs.name();
                    self.mounted = Some(super::shared::Handle::new(fs));
                    self.mounted_volume = Some((name, writable));
                    self.mounted_boot = boot;
                    self.medium =
                        crate::block::devices().get(volume.disk).and_then(|d| d.medium()).map(|m| (volume.disk, m));
                    return Ok(fs_name);
                }
                Ok(None) => {}
                // recognized, but could not mount
                Err(reason) => {
                    error = MountError { driver: Some(driver), identified: None, reason };
                    if refusal_is_final(driver) {
                        break;
                    }
                }
            }
        }
        super::claims::release_one(&name);
        if error.driver.is_none() {
            error.identified = volume.foreign();
        }
        Err(error)
    }

    /// A volume of `lsblk` by name, for raw sector access.
    pub fn volume_named(&mut self, name: &str) -> Option<crate::part::Volume> {
        self.sync_volumes();
        self.find_volume(name).ok().map(|at| self.volumes[at].clone())
    }

    /// Opens a volume of `lsblk` read-only next to the mounted one (the DOS machine's drive A:). Nothing is mounted.
    pub fn open_read_only(&mut self, name: &str) -> Result<alloc::boxed::Box<dyn crate::fs::FileSystem>, &'static str> {
        self.sync_volumes();
        let at = self.find_volume(name)?;
        let volume = self.volumes[at].clone();
        if volume.foreign().is_some() {
            return Err("no supported filesystem");
        }
        for (driver, mount) in DRIVERS {
            match mount(&volume, false) {
                Ok(Some(fs)) => return Ok(fs),
                Err(reason) if refusal_is_final(driver) => return Err(reason),
                _ => {}
            }
        }
        Err("no supported filesystem")
    }

    /// One directory listing for the shell's Tab completion (relative to the current directory): no symbolic link is
    /// followed and nothing else is read. With it: whether names on this file system match without regard to case.
    pub fn list_for_completion(&mut self, dir: &str) -> Option<(Vec<crate::fs::DirEntry>, bool)> {
        let path = self.absolute(dir);
        self.drop_stale();
        let spot = self.place(&path).ok()?;
        let points = self.points_below(&path);
        // no waiting behind another terminal's long copy on the same volume: no completion this time
        let mut fs = self.handle(&spot.id).ok()?.try_lock()?;
        let name = fs.name();
        let any_case = matches!(name, "FAT32" | "FAT16" | "FAT12" | "exFAT" | "NTFS" | "HFS+")
            || name.starts_with("ISO")
            || (name == "APFS" && !fs.case_sensitive());
        let entries = fs.list(&spot.path).ok();
        if points.is_empty() {
            return entries.map(|entries| (entries, any_case));
        }
        Some((super::mounttab::with_points(entries.unwrap_or_default(), points), any_case))
    }

    /// Every volume with its file system, found by trying the drivers read-only (nothing stays mounted).
    pub fn places(&mut self) -> Vec<Place> {
        let (aliases, idents) = (super::names::aliases(), self.idents().to_vec());
        self.volumes
            .iter()
            .zip(idents)
            .map(|(v, ident)| {
                let mut found: (&'static str, Option<&'static str>) = ("unknown", None);
                let identified = v.foreign();
                let mut seen = identified.is_some();
                for (driver, mount) in DRIVERS.into_iter().filter(|_| identified.is_none()) {
                    match mount(v, false) {
                        Ok(Some(fs)) => {
                            found = (fs.name(), None);
                            seen = true;
                        }
                        Ok(None) => {}
                        Err(reason) => {
                            found = (driver, Some(reason));
                            seen = true;
                        }
                    }
                    if seen {
                        break;
                    }
                }
                if let Some(what) = identified {
                    found = (what.split(" (").next().unwrap_or(what), Some(what));
                } else if !seen {
                    found = ("unknown", Some("no supported file system"));
                }
                Place {
                    name: ident.id.clone(),
                    title: ident.display(&aliases),
                    ident,
                    mib: v.sectors / 2048,
                    kind: v.kind,
                    fs: found.0,
                    refusal: found.1,
                    encrypted: if super::unlock::is_unlocked(v.kind) {
                        Some(true)
                    } else {
                        identified
                            .is_some_and(|what| what.starts_with("LUKS") || what.starts_with("BitLocker"))
                            .then_some(false)
                    },
                }
            })
            .collect()
    }
}
