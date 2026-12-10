//! Shell commands for disks and files.

mod commands;
mod places;
pub use places::Place;
mod range;
mod unlock;
pub use unlock::volumes_generation;
mod volcmd;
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
    mounted: Option<Box<dyn FileSystem>>,
    mounted_volume: Option<(String, bool)>, // name and writable of the mounted volume
    medium: Option<(usize, u32)>,           // disk and medium number of a mounted volume on a removable drive
    cwd: String,
    blocks: u32, // block::generation() when the volumes were looked for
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

impl Files {
    pub fn new() -> Files {
        Files {
            volumes: part::scan(),
            mounted: None,
            mounted_volume: None,
            medium: None,
            cwd: String::from("/"),
            blocks: crate::block::generation(),
        }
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
        for kept in old.into_iter().filter(|v| v.kind == "unlocked LUKS") {
            if let Some(v) = self.volumes.iter_mut().find(|v| v.disk == kept.disk && v.number == kept.number) {
                *v = kept;
            }
        }
        true
    }

    pub fn mounted_name(&self) -> Option<&'static str> {
        self.mounted.as_ref().map(|fs| fs.name())
    }

    /// (name for `mount`, description) of every volume.
    pub fn volume_list(&self) -> Vec<(String, String)> {
        self.volumes
            .iter()
            .map(|v| {
                let name = format!("d{}p{}", v.disk, v.number);
                let text = format!("{name}  {} MiB  {}", v.sectors / 2048, v.kind);
                (name, text)
            })
            .collect()
    }

    /// `path` must be absolute and normalized.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        match self.fs()?.list(path) {
            Err(e) => match self.resolve(path)? {
                resolved if resolved != path => self.fs()?.list(&resolved),
                _ => Err(e),
            },
            ok => ok,
        }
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
        match self.fs()?.read_file(path) {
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
        match self.fs()?.stat(&path) {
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
        let path = self.resolve(&path)?;
        self.fs()?.write_at(&path, offset, data)
    }

    /// Cuts or extends a file.
    pub fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        let path = self.absolute(path);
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

    fn fs(&mut self) -> Result<&mut Box<dyn FileSystem>> {
        self.drop_stale();
        self.mounted.as_mut().ok_or("nothing mounted")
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
        self.fs()?.remove(&path)
    }

    /// Removes a file, or a folder with everything in it.
    pub fn remove_all(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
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
        self.fs().is_ok_and(|fs| fs.stat(&path).is_ok())
            || self.is_dir(&path)
            || self.fs().is_ok_and(|fs| fs.read_file(&path).is_ok())
    }

    fn is_dir(&mut self, path: &str) -> bool {
        self.fs().is_ok_and(|fs| fs.list(path).is_ok())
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

    pub fn unmount(&mut self) -> Result<()> {
        self.cwd = String::from("/");
        self.mounted_volume = None;
        self.medium = None;
        match self.mounted.take() {
            Some(mut fs) => fs.sync(),
            None => Ok(()),
        }
    }

    pub fn execute(&mut self, command: &str, args: &str) {
        if let Err(e) = self.run(command, args) {
            println!("error: {e}");
            crate::script::fail();
        }
    }
}
