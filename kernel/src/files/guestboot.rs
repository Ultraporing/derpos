//! What a virtual machine takes from the disks (`guest`, docs/guest.md): volumes of its own, held so that DerpOS
//! mounts none of them meanwhile, and the kernel and initial RAM disk of an installed Linux. Nothing is written; the
//! names and files of the volumes are untrusted.

use super::claims::{self, Exclusive, ReadOnly};
use super::osdetect::{Family, System};
use super::{Files, fstab};
use crate::block::{self, BlockDevice, Result};
use crate::fs::{FileSystem, Kind};
use crate::vm::guest::{LINES, find};
use crate::{mem, println};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A volume that belongs to the guest while this lives.
pub struct GuestVolume {
    pub volume: crate::part::Volume,
    _claim: Exclusive,
}

/// A whole disk, with its partition table, that a guest reads; none of its volumes is mounted read-write while this
/// lives.
pub struct GuestDisk {
    /// Fails once the medium of a removable drive is changed.
    pub device: Arc<dyn BlockDevice>,
    _claims: Vec<ReadOnly>,
}

/// An installed Linux, ready to boot.
pub struct Installed {
    pub name: String,
    /// The volume of its root, the guest's first disk.
    pub root: String,
    pub kernel: Vec<u8>,
    pub initrd: Vec<u8>,
    /// The root volume, then those of its `fstab`.
    pub disks: Vec<GuestVolume>,
    /// Extra kernel arguments that its `fstab` asks for.
    pub flags: Option<String>,
}

const KERNEL_MAX: u64 = 64 << 20;

/// The kernel and RAM disk in `folder` of a volume, read whole.
fn boot_files(fs: &mut dyn FileSystem, folder: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    let Ok(entries) = fs.list(folder) else { return Ok(None) };
    let files: Vec<(&str, u64)> =
        entries.iter().filter(|e| matches!(e.kind, Kind::File)).map(|e| (e.name.as_str(), e.size)).collect();
    let names: Vec<&str> = files.iter().map(|&(name, _)| name).collect();
    let Some((kernel, initrd)) = find::choose(&names) else { return Ok(None) };
    let mut read = |name: &str, limit: u64| -> Result<Vec<u8>> {
        let size = files.iter().find(|&&(n, _)| n == name).map_or(0, |&(_, size)| size);
        if size > limit {
            return Err("the kernel or its RAM disk is too large for the memory");
        }
        let data = fs.read_file(&format!("{}/{name}", folder.trim_end_matches('/')))?;
        println!("guest: {name} ({} KiB)", data.len() >> 10);
        Ok(data)
    };
    let kernel = read(kernel, KERNEL_MAX)?;
    let initrd = match initrd {
        Some(name) => read(name, mem::spare() as u64 / 4)?,
        None => Vec::new(),
    };
    Ok(Some((kernel, initrd)))
}

impl Files {
    /// Takes the volume `name` for a guest: it must not be mounted anywhere.
    pub fn guest_volume(&mut self, name: &str) -> Result<GuestVolume> {
        self.sync_volumes();
        let id = self.volume_id(name)?;
        let at = self.find_volume(&id)?;
        let claim = claims::exclusive(&id)?;
        Ok(GuestVolume { volume: self.volumes[at].clone(), _claim: claim })
    }

    /// Takes the whole disk `number` (`d0`, `d1`, ...) for a guest, which only reads it.
    pub fn guest_disk(&mut self, number: usize) -> Result<GuestDisk> {
        self.sync_volumes();
        let device = block::devices().get(number).cloned().ok_or("no such disk (see lsblk)")?;
        if !device.present() || device.sector_count() == 0 {
            return Err("the drive has no medium");
        }
        // the partition table counts in the disk's own sectors, and the guest's disks have sectors of 512 bytes
        if device.sector_size() != 512 {
            return Err("a disk with sectors other than 512 bytes cannot be given to a guest");
        }
        let claims = self.volumes.iter().filter(|v| v.disk == number);
        let claims = claims.map(|v| claims::read_only(&format!("d{number}p{}", v.number)));
        Ok(GuestDisk { _claims: claims.collect::<Result<_>>()?, device: block::guard(device) })
    }

    /// The installed Linux `want` means (its volume or name; the first one without).
    fn installed_linux(&mut self, want: Option<&str>) -> Result<System> {
        let mut systems = self.systems();
        systems.retain(|s| s.family == Family::Linux);
        let id = want.and_then(|w| self.volume_id(w).ok());
        let at = match want {
            None => (!systems.is_empty()).then_some(0),
            Some(w) => systems.iter().position(|s| s.drives.first() == id.as_ref() || s.name.eq_ignore_ascii_case(w)),
        };
        let at = at.ok_or("no installed Linux found (lsos shows the systems)")?;
        for (n, other) in systems.iter().enumerate().filter(|&(n, _)| n != at) {
            println!("guest: also installed: {} (guest -o {})", other.name, systems[n].drives[0]);
        }
        Ok(systems.swap_remove(at))
    }

    /// Everything needed to boot an installed Linux from its volume.
    pub fn guest_system(&mut self, want: Option<&str>) -> Result<Installed> {
        let system = self.installed_linux(want)?;
        let root = system.drives.first().cloned().ok_or("the system has no volume")?;
        println!("guest: booting {} from {root}", system.name);
        let mut ids = alloc::vec![root.clone()];
        let mut disks = alloc::vec![self.guest_volume(&root)?];
        for id in system.drives.iter().skip(1) {
            if disks.len() >= LINES.len() {
                break;
            }
            match self.guest_volume(id) {
                Ok(disk) => {
                    disks.push(disk);
                    ids.push(id.clone());
                }
                Err(e) => println!("guest: {id} is not given to the guest: {e}"),
            }
        }
        // the kernel lies on the volume of /boot, in /boot of the root, or on the EFI system partition
        let on =
            |point: &str| system.mounts.iter().find(|(p, id)| p == point && ids.contains(id)).map(|(_, id)| id.clone());
        let places = [(on("/boot"), "/"), (Some(root.clone()), "/boot"), (on("/boot/efi"), "/"), (on("/efi"), "/")];
        let mut found = None;
        for (id, folder) in places {
            let Some(id) = id else { continue };
            let mut fs = self.open_read_only(&id)?;
            found = boot_files(fs.as_mut(), folder)?;
            if found.is_some() {
                break;
            }
        }
        let (kernel, initrd) = found.ok_or("no kernel (vmlinuz) found on the system's volumes")?;
        let mut fs = self.open_read_only(&root)?;
        let flags = fs
            .list("/etc")
            .unwrap_or_default()
            .iter()
            .find(|e| e.name == "fstab" && matches!(e.kind, Kind::File) && e.size <= fstab::FSTAB_MAX as u64)
            .and_then(|_| fs.read_file("/etc/fstab").ok())
            .and_then(|text| find::root_flags(&String::from_utf8_lossy(&text)));
        Ok(Installed { name: system.name, root, kernel, initrd, disks, flags })
    }
}
