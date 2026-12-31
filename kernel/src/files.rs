//! Shell commands for disks and files.

mod alias;
mod claims;
mod commands;
mod copyfile;
mod drivemap;
mod fresh;
mod fstab;
mod guard;
mod guestboot;
mod held;
mod install;
mod install_copy;
pub mod installs;
mod label;
pub mod mounttab;
pub mod names;
mod osdetect;
mod overlay;
mod overlaylimit;
mod overlayserve;
mod places;
pub use guestboot::{GuestDisk, GuestVolume};
pub use osdetect::{Family, System};
pub use places::Place;
mod range;
pub mod route;
mod scrubcmd;
mod shared;
pub mod space;
pub use shared::Shared;
mod tree;
mod unlock;
pub use unlock::volumes_generation;
mod volcmd;
pub mod winscope;
pub mod winsxs;
mod winver;
mod write;

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::{self, Volume};
use crate::{apfs, btrfs, derpfs, exfat, ext4, fat16, fat32, hfsplus, iso9660, ntfs, println, xfs};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

type Mounter = fn(&Volume, bool) -> Result<Option<Box<dyn FileSystem>>>;
const DRIVERS: [(&str, Mounter); 11] = [
    ("DerpFS", derpfs::mount),
    // early: the container's magic is exact, and stale boot sectors of an older file system are no reason
    ("APFS", apfs::mount),
    ("FAT32", fat32::mount),
    ("FAT12/16", fat16::mount),
    ("ISO 9660", iso9660::mount),
    ("exFAT", exfat::mount),
    ("ext4", ext4::mount),
    ("NTFS", ntfs::mount),
    ("XFS", xfs::mount),
    ("btrfs", btrfs::mount),
    ("HFS+", hfsplus::mount),
];

pub struct Files {
    volumes: Vec<Volume>,
    mounted: Option<shared::Handle>, // the current volume, maybe shared with the desktop's terminals (shared.rs)
    mounted_volume: Option<(String, bool)>, // name and writable of the mounted volume
    medium: Option<(usize, u32)>,    // disk and medium number of a mounted volume on a removable drive
    cwd: String,
    blocks: u32,                             // block::generation() when the volumes were looked for
    names: Option<(u32, Vec<names::Ident>)>, // the names of `volumes` and the volumes_generation() they belong to
    mounted_boot: bool,                      // the mounted volume is the one the system started from
    force: bool,                             // the shell's -f for this one command: boot files may be changed
    program: bool,                           // the requests being served come from a program (guard.rs)
    held: Vec<held::Held>,                   // mounted volumes besides the current one (held.rs)
    run_as: Option<String>,                  // the user the requests being served are for (installs.rs)
    points: Vec<mounttab::Point>,            // mount points of this console (mounttab.rs)
}

/// Cuts the next word, or a "quoted string", off `rest`.
fn word<'a>(rest: &mut &'a str) -> &'a str {
    let s = rest.trim_start_matches([' ', '\t']); // other spaces may start a name
    let (stop, s) = match s.strip_prefix('"') {
        Some(inner) => ('"', inner),
        None => (' ', s),
    };
    let (head, tail) = s.split_once(stop).unwrap_or((s, ""));
    // after a closing quote the separating space belongs to the quote
    *rest = if stop == '"' { tail.strip_prefix(' ').unwrap_or(tail) } else { tail };
    head
}

/// Is the volume `id` (`d0p2`) mounted on any console? Then nothing else may write it: two drivers with two
/// caches on one volume would destroy it.
pub fn volume_in_use(id: &str) -> bool {
    claims::held_anywhere(id)
}

impl Files {
    pub fn new() -> Files {
        let mut files = Files {
            volumes: part::scan(),
            mounted: None,
            mounted_volume: None,
            medium: None,
            cwd: String::from("/"),
            blocks: crate::block::generation(),
            names: None,
            mounted_boot: false,
            force: false,
            program: false,
            held: Vec::new(),
            run_as: None,
            points: Vec::new(),
        };
        files.idents(); // read once here, so that Tab completion has the names without reading a disk
        files
    }

    /// The names of the volumes, in the order of `volumes` (looked up again when the list changed).
    pub fn idents(&mut self) -> &[names::Ident] {
        let now = volumes_generation();
        let fresh = self.names.as_ref().is_some_and(|(at, list)| *at == now && list.len() == self.volumes.len());
        if !fresh {
            let list = self
                .volumes
                .iter()
                .map(|v| names::Ident::new(v, crate::settings::boot::is_boot(v), crate::settings::system::is_system(v)))
                .collect();
            self.names = Some((now, list));
        }
        self.names.as_ref().map_or(&[], |(_, list)| list.as_slice())
    }

    /// The index of the volume a typed name means: id, alias or label (`names::resolve`).
    fn find_volume(&mut self, name: &str) -> Result<usize> {
        names::resolve(self.idents(), name)
    }

    /// The id (`d1p2`) of the volume a typed name means.
    pub fn volume_id(&mut self, name: &str) -> Result<String> {
        let at = self.find_volume(name)?;
        Ok(format!("d{}p{}", self.volumes[at].disk, self.volumes[at].number))
    }

    /// The name people see for a volume id (the id itself if it is unknown).
    pub fn display_name(&mut self, id: &str) -> String {
        let aliases = names::aliases();
        self.idents().iter().find(|i| i.id == id).map_or_else(|| String::from(id), |i| i.display(&aliases))
    }

    /// Looks for the volumes again if a disk came or went (USB sticks) and nothing is mounted (a mounted volume
    /// keeps its place in the list). An unlocked LUKS volume stays unlocked. True if the list was read again.
    pub fn sync_volumes(&mut self) -> bool {
        self.drop_stale();
        let now = crate::block::generation();
        if now == self.blocks || self.mounted.is_some() {
            return false;
        }
        self.blocks = now;
        let old = core::mem::take(&mut self.volumes);
        self.volumes = part::scan();
        for kept in old.into_iter().filter(|v| unlock::is_unlocked(v.kind)) {
            if let Some(v) = self.volumes.iter_mut().find(|v| v.disk == kept.disk && v.number == kept.number) {
                *v = kept;
            }
        }
        self.idents();
        true
    }

    pub fn mounted_name(&self) -> Option<&'static str> {
        self.mounted.as_ref().map(|fs| fs.name())
    }

    /// The names `mount` takes for every volume (the id, and the name people see when it differs), each with a
    /// description. Reads no disk: names that were not looked up yet are left out.
    pub fn volume_list(&self) -> Vec<(String, String)> {
        let aliases = names::aliases();
        let idents = self.names.as_ref().map_or(&[][..], |(_, list)| list.as_slice());
        let mut out = Vec::new();
        for (n, v) in self.volumes.iter().enumerate() {
            let id = format!("d{}p{}", v.disk, v.number);
            let text = format!("{id}  {} MiB  {}", v.sectors / 2048, v.kind);
            if let Some(shown) = idents.get(n).map(|i| i.display(&aliases)).filter(|s| *s != id) {
                out.push((shown, text.clone()));
            }
            out.push((id, text));
        }
        out
    }

    /// The entries of a directory, `path` relative to the current one or absolute. Mount points (and the folders on
    /// the way to them, which need not exist on the volume) are listed as folders.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let path = self.absolute(path);
        let entries = self.spot(&path).and_then(|spot| self.list_spot(&spot));
        let points = self.points_below(&path);
        if points.is_empty() { entries } else { Ok(mounttab::with_points(entries.unwrap_or_default(), points)) }
    }

    /// The entries of a folder on its volume, without mount points.
    fn list_spot(&mut self, spot: &route::Spot) -> Result<Vec<DirEntry>> {
        let mut entries = self.follow(spot, false, |fs, path| fs.list(path))?;
        // a name with a slash would be a path: no file system allows it, a made disk can hold it
        entries.retain(|e| !e.name.is_empty() && !e.name.contains(['/', '\0']));
        Ok(entries)
    }

    /// Reads a file, following symbolic links.
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let spot = self.spot(path)?;
        self.follow(&spot, true, |fs, path| fs.read_file(path))
    }

    /// Size and kind of a path (symbolic links followed), without reading the file.
    pub fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let path = self.absolute(path);
        if !self.points_below(&path).is_empty() {
            let name = String::from(path.rsplit('/').next().unwrap_or(""));
            return Ok(DirEntry { name, kind: Kind::Directory, size: 0 });
        }
        let spot = self.spot(&path)?;
        let entry = self.follow(&spot, false, |fs, path| fs.stat(path))?;
        if !matches!(entry.kind, Kind::Symlink(_)) {
            return Ok(entry);
        }
        let target = self.resolve(&spot)?;
        self.follow(&target, false, |fs, path| fs.stat(path))
    }

    /// Reads up to `out.len()` bytes at `offset` (symbolic links followed); how many were read.
    pub fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let spot = self.spot(path)?;
        self.follow(&spot, true, |fs, path| fs.read_at(path, offset, out))
    }

    /// The place of a file that is changed in place: guarded, symbolic links followed.
    fn changing(&mut self, path: &str) -> Result<route::Spot> {
        let spot = self.spot(path)?;
        self.guard(&spot, false)?;
        let spot = self.resolve(&spot)?;
        self.keep_private(&spot)?;
        Ok(spot)
    }

    /// Writes at `offset`, growing the file if needed.
    pub fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        let spot = self.changing(path)?;
        self.fs_on(&spot)?.write_at(&spot.path, offset, data)
    }

    /// Cuts or extends a file.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        let spot = self.changing(path)?;
        self.fs_on(&spot)?.set_len(&spot.path, len)
    }

    /// Creates or replaces a file.
    pub fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        if !self.points_below(&self.absolute(path)).is_empty() {
            return Err("this is a folder"); // on the way to a mount point: the file would be hidden
        }
        let spot = self.spot(path)?;
        self.guard(&spot, false)?;
        self.fs_on(&spot)?.write_file(&spot.path, data)
    }

    pub fn make_dir(&mut self, path: &str) -> Result<()> {
        let spot = self.spot(path)?;
        if spot.is_root() {
            return Err("already exists");
        }
        self.keep_folder(&spot)?;
        self.fs_on(&spot)?.mkdir(&spot.path)
    }

    /// Joins cwd and path and resolves "." and "..". In a program's path that names a volume (`/@d0p2/..`, route.rs)
    /// the volume is its root: `..` does not leave it.
    fn absolute(&self, path: &str) -> String {
        let joined = if path.starts_with('/') { String::from(path) } else { format!("{}/{path}", self.cwd) };
        match route::split_volume(&joined).filter(|_| self.program) {
            Some((id, rest)) => route::volume_path(id, &mounttab::normalize(&rest)),
            None => mounttab::normalize(&joined),
        }
    }

    /// Writes back and unmounts every mounted volume, the current one and those in the background.
    pub fn unmount(&mut self) -> Result<()> {
        let held = self.unmount_held();
        self.drop_points_of(None);
        self.cwd = String::from("/");
        self.mounted_volume = None;
        self.mounted_boot = false;
        self.medium = None;
        let current = match self.mounted.take() {
            Some(fs) => fs.close(true),
            None => Ok(()),
        };
        // only after writing back: the volumes this console mounted (not those it borrowed) are free again
        claims::release();
        current.and(held)
    }

    pub fn execute(&mut self, command: &str, args: &str) {
        let result = self.run(command, args);
        self.force = false; // -f counts for one command
        if let Err(e) = result {
            println!("error: {e}");
            crate::script::fail();
        }
    }
}

/// Checks of the volume names and of the boot file guard, for `selftest`.
pub fn selftest() -> bool {
    guard::selftest()
        && names::selftest()
        && drivemap::selftest()
        && route::selftest()
        && mounttab::selftest()
        && tree::selftest()
        && fresh::selftest()
        && claims::selftest()
        && winver::selftest()
        && fstab::selftest()
        && installs::selftest()
        && winscope::selftest()
        && overlay::selftest()
        && winsxs::selftest()
}
