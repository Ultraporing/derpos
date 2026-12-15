//! Shell commands for disks and files.

mod alias;
mod claims;
mod commands;
mod drivemap;
mod fstab;
mod guard;
mod held;
pub mod installs;
mod label;
pub mod names;
mod osdetect;
mod places;
pub use osdetect::System;
pub use places::Place;
mod range;
pub mod route;
mod scrubcmd;
mod shared;
pub use shared::Shared;
mod unlock;
pub use unlock::volumes_generation;
mod volcmd;
mod winver;
mod write;

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::{self, Volume};
use crate::{btrfs, derpfs, exfat, ext4, fat16, fat32, hfsplus, iso9660, ntfs, println, xfs};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

type Mounter = fn(&Volume, bool) -> Result<Option<Box<dyn FileSystem>>>;
const DRIVERS: [(&str, Mounter); 10] = [
    ("DerpFS", derpfs::mount),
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
    held: Vec<held::Held>,                   // mounted volumes besides the current one (held.rs)
    run_as: Option<String>,                  // the user the requests being served are for (installs.rs)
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
            held: Vec::new(),
            run_as: None,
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

    /// `path` must be absolute and normalized.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let first = self.fs()?.list(path);
        let mut entries = match first {
            Err(e) => match self.resolve(path)? {
                resolved if resolved != path => self.fs()?.list(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }?;
        // a name with a slash would be a path: no file system allows it, a made disk can hold it
        entries.retain(|e| !e.name.is_empty() && !e.name.contains(['/', '\0']));
        Ok(entries)
    }

    /// The entries of a directory, `path` relative to the current one or absolute.
    pub fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let path = self.absolute(path);
        self.list_dir(&path)
    }

    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let path = self.absolute(path);
        self.read_abs(&path)
    }

    /// Reads an absolute path, following symbolic links.
    fn read_abs(&mut self, path: &str) -> Result<Vec<u8>> {
        let first = self.fs()?.read_file(path);
        match first {
            Err(e) => match self.resolve(path)? {
                resolved if resolved != path => self.fs()?.read_file(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
    }

    /// Size and kind of a path (symbolic links followed), without reading the file.
    pub fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let path = self.absolute(path);
        let first = self.fs()?.stat(&path);
        match first {
            Err(e) => match self.resolve(&path)? {
                resolved if resolved != path => self.fs()?.stat(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
    }

    /// Reads up to `out.len()` bytes at `offset` (symbolic links followed); how many were read.
    pub fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let path = self.absolute(path);
        let path = self.resolve(&path)?;
        self.fs()?.read_at(&path, offset, out)
    }

    /// Writes at `offset`, growing the file if needed.
    pub fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        let path = self.absolute(path);
        self.guard(&path, false)?;
        let path = self.resolve(&path)?;
        self.fs()?.write_at(&path, offset, data)
    }

    /// Cuts or extends a file.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        let path = self.absolute(path);
        self.guard(&path, false)?;
        let path = self.resolve(&path)?;
        self.fs()?.set_len(&path, len)
    }

    /// Follows symbolic links in an absolute path; the path itself if there are none
    /// (or the part that cannot be looked up: the caller's error stands).
    fn resolve(&mut self, path: &str) -> Result<String> {
        let mut path = String::from(path);
        'again: for _ in 0..16 {
            let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
            let mut prefix = String::new();
            for (i, part) in parts.iter().enumerate() {
                let entries = match self.fs()?.list(if prefix.is_empty() { "/" } else { &prefix }) {
                    Ok(entries) => entries,
                    Err(_) => return Ok(path),
                };
                match entries.into_iter().find(|e| e.name == *part) {
                    Some(DirEntry { kind: Kind::Symlink(target), .. }) if !target.is_empty() => {
                        let base = if target.starts_with('/') { target } else { format!("{prefix}/{target}") };
                        path = self.absolute(&format!("{base}/{}", parts[i + 1..].join("/")));
                        continue 'again;
                    }
                    Some(_) => {}
                    None => return Ok(path),
                }
                prefix = format!("{prefix}/{part}");
            }
            return Ok(path);
        }
        Err("too many levels of symbolic links")
    }

    /// Creates or replaces a file.
    pub fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let path = self.absolute(path);
        self.guard(&path, false)?;
        self.fs()?.write_file(&path, data)
    }

    /// Joins cwd and path and resolves "." and "..".
    fn absolute(&self, path: &str) -> String {
        let joined = if path.starts_with('/') { String::from(path) } else { format!("{}/{path}", self.cwd) };
        let mut parts: Vec<&str> = Vec::new();
        for p in joined.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(p),
            }
        }
        format!("/{}", parts.join("/"))
    }

    /// The current file system for one call, under its volume's lock (shared.rs): no other call of this `Files`
    /// can run while it is held.
    fn fs(&mut self) -> Result<crate::sync::MutexGuard<'_, Box<dyn FileSystem>>> {
        self.drop_stale();
        self.mounted.as_ref().ok_or("nothing mounted")?.lock()
    }

    pub fn make_dir(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        self.fs()?.mkdir(&path)
    }

    /// Removes one file or one empty folder (what unlink and rmdir do).
    pub fn remove_entry(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
        self.guard(&path, true)?;
        self.fs()?.remove(&path)
    }

    /// Removes a file, or a folder with everything in it.
    pub fn remove_all(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
        self.guard(&path, true)?;
        self.remove_tree(&path)
    }

    /// Copies a file or a folder to a name that is not taken.
    pub fn copy_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        if from == to || to.starts_with(&format!("{}/", from.trim_end_matches('/'))) {
            return Err("cannot copy onto itself or into itself");
        }
        if self.exists(&to) {
            return Err("the target exists");
        }
        self.guard(&to, false)?;
        if self.is_dir(&from) {
            self.copy_tree(&from, &to)
        } else {
            let data = self.read_abs(&from)?;
            self.fs()?.write_file(&to, &data)
        }
    }

    /// Moves a file or folder to a name that is not taken: renamed where the file system can, else copied,
    /// checked, then removed.
    pub fn move_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        let inside = to.starts_with(&format!("{}/", from.trim_end_matches('/')));
        self.guard(&from, true)?;
        self.guard(&to, false)?;
        if from != "/" && !inside && self.fs()?.rename(&from, &to)? {
            return Ok(());
        }
        let file = !self.is_dir(&from);
        self.copy_any(&from, &to)?;
        if file && self.read_abs(&to)? != self.read_abs(&from)? {
            return Err("the copy does not match, the original is kept");
        }
        self.remove_all(&from)
    }

    pub fn exists(&mut self, path: &str) -> bool {
        let path = self.absolute(path);
        self.fs().is_ok_and(|mut fs| fs.stat(&path).is_ok())
            || self.is_dir(&path)
            || self.fs().is_ok_and(|mut fs| fs.read_file(&path).is_ok())
    }

    fn is_dir(&mut self, path: &str) -> bool {
        self.fs().is_ok_and(|mut fs| fs.list(path).is_ok())
    }

    /// Prints the paths below `dir` whose names contain `pattern`.
    fn find(&mut self, dir: &str, pattern: &str, found: &mut u32, depth: u32) -> Result<()> {
        if depth > 32 || *found >= 5000 {
            return Ok(());
        }
        for entry in self.list_dir(dir)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let path = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
            if pattern.is_empty() || entry.name.to_lowercase().contains(pattern) {
                println!("{path}");
                *found += 1;
            }
            if matches!(entry.kind, Kind::Directory) {
                self.find(&path, pattern, found, depth + 1)?;
            }
        }
        Ok(())
    }

    fn measure(&mut self, path: &str, bytes: &mut u64, files: &mut u64, folders: &mut u64, depth: u32) -> Result<()> {
        if depth > 32 {
            return Ok(());
        }
        for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            match entry.kind {
                Kind::Directory => {
                    *folders += 1;
                    self.measure(
                        &format!("{}/{}", path.trim_end_matches('/'), entry.name),
                        bytes,
                        files,
                        folders,
                        depth + 1,
                    )?;
                }
                Kind::File => {
                    *files += 1;
                    *bytes += entry.size;
                }
                Kind::Symlink(_) => {}
            }
        }
        Ok(())
    }

    /// Copies a folder with everything in it. Links are skipped.
    fn copy_tree(&mut self, from: &str, to: &str) -> Result<()> {
        if !self.is_dir(to) {
            self.fs()?.mkdir(to)?;
        }
        for entry in self.list_dir(from)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let (source, target) = (
                format!("{}/{}", from.trim_end_matches('/'), entry.name),
                format!("{}/{}", to.trim_end_matches('/'), entry.name),
            );
            match entry.kind {
                Kind::Directory => self.copy_tree(&source, &target)?,
                Kind::File => {
                    let data = self.read_abs(&source)?;
                    self.guard(&target, false)?;
                    self.fs()?.write_file(&target, &data)?;
                }
                Kind::Symlink(_) => println!("skipping the link {source}"),
            }
        }
        Ok(())
    }

    /// Removes a file, or a folder with everything in it. Links are removed, not followed.
    fn remove_tree(&mut self, path: &str) -> Result<()> {
        // a link to a folder is removed itself: its target is not touched
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = if parent.is_empty() { "/" } else { parent };
        let is_link = self.list_dir(parent)?.iter().any(|e| e.name == name && matches!(e.kind, Kind::Symlink(_)));
        if !is_link && self.list_dir(path).is_ok() {
            for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
                let child = format!("{}/{}", path.trim_end_matches('/'), entry.name);
                match entry.kind {
                    Kind::Directory => self.remove_tree(&child)?,
                    _ => self.fs()?.remove(&child)?,
                }
            }
        }
        self.fs()?.remove(path)
    }

    /// Writes back and unmounts every mounted volume, the current one and those in the background.
    pub fn unmount(&mut self) -> Result<()> {
        let held = self.unmount_held();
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
        && winver::selftest()
        && fstab::selftest()
        && installs::selftest()
}
