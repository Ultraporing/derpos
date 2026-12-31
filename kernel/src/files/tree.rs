//! Whole trees: copy, move, remove, find and measure (`cp -r`, `mv`, `rm -r`, `find`, `du` and the explorer). Copy
//! and move work from one volume to another. They and `remove` walk the volume itself, not the tree with its mount
//! points: a volume mounted below a folder is neither copied nor emptied with it.

use super::guard::folded;
use super::route::Spot;
use super::{Files, word};
use crate::block::Result;
use crate::fs::{DirEntry, Kind};
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The deepest nesting a walk goes into: a made disk can hold a folder that leads back to itself, and every level
/// takes room on the kernel stack.
pub(super) const MAX_DEPTH: u32 = 32;

pub(super) const TOO_DEEP: &str = "folders are nested too deep (more than 32 levels, or a loop on the disk)";
const ROOT: &str = "refusing to remove the root";
const POINT: &str = "a volume is mounted there or below it (umount <path> first)";
const EXISTS: &str = "the target exists";

/// `.` and `..` lead back up: no walk follows them.
pub(super) fn real(entries: Vec<DirEntry>) -> impl Iterator<Item = DirEntry> {
    entries.into_iter().filter(|e| e.name != "." && e.name != "..")
}

/// Is `path` the folder (or file) `top` itself or below it?
fn below(top: &str, path: &str) -> bool {
    path.strip_prefix(top.trim_end_matches('/')).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Files {
    /// Removes one file or one empty folder (what unlink and rmdir do).
    pub fn remove_entry(&mut self, path: &str) -> Result<()> {
        let spot = self.removable(path)?;
        self.fs_on(&spot)?.remove(&spot.path)
    }

    /// Removes a file, or a folder with everything in it.
    pub fn remove_all(&mut self, path: &str) -> Result<()> {
        let spot = self.removable(path)?;
        self.remove_tree(&spot)
    }

    /// The place of a path that is to go: not a root, no mount point in the way, no boot file.
    fn removable(&mut self, path: &str) -> Result<Spot> {
        let path = self.absolute(path);
        if path == "/" {
            return Err(ROOT);
        }
        if self.holds_point(&path) {
            return Err(POINT);
        }
        let spot = self.spot(&path)?;
        if spot.is_root() {
            return Err(ROOT);
        }
        self.guard(&spot, true)?;
        Ok(spot)
    }

    /// Copies a file or a folder to a name that is not taken.
    pub fn copy_any(&mut self, from: &str, to: &str) -> Result<()> {
        let from = self.spot(from)?;
        self.copy_spot(&from, to)
    }

    /// `copy_any` from a place noted earlier (the explorer's clipboard).
    pub fn copy_spot(&mut self, from: &Spot, to: &str) -> Result<()> {
        let to = self.target(to)?;
        self.transfer(from, &to, false, false)
    }

    /// Copies one file (no folder) to a name that is not taken, for programs.
    pub fn copy_file_new(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.spot(from)?, self.target(to)?);
        if self.has(&to) {
            return Err(EXISTS);
        }
        self.guard(&to, false)?;
        self.copy_file(&from, &to)
    }

    /// Moves a file or folder to a name that is not taken: renamed where the file system can, else (always from one
    /// volume to another) copied, checked, then removed.
    pub fn move_any(&mut self, from: &str, to: &str) -> Result<()> {
        self.move_to(from, to, false)
    }

    fn move_to(&mut self, from: &str, to: &str, replace: bool) -> Result<()> {
        if self.holds_point(&self.absolute(from)) {
            return Err(POINT);
        }
        let (from, to) = (self.spot(from)?, self.target(to)?);
        self.transfer(&from, &to, true, replace)
    }

    /// The place something is written to; not a folder that has mount points below it, where it would be hidden.
    fn target(&mut self, path: &str) -> Result<Spot> {
        if !self.points_below(&self.absolute(path)).is_empty() {
            return Err(POINT);
        }
        self.spot(path)
    }

    /// The shell's `cp [-r] [-f]` and `mv [-f]`: an existing file is replaced, into an existing folder goes the
    /// source under its own name.
    pub(super) fn transfer_command(&mut self, command: &str, mut args: &str) -> Result<()> {
        let moving = command == "mv";
        let (recursive, first) = self.options(&mut args, if moving { "f" } else { "rf" });
        let to = word(&mut args);
        if first.is_empty() || to.is_empty() {
            println!("usage: {command} {}<from> <to or folder>", if moving { "[-f] " } else { "[-r] [-f] " });
            crate::script::fail();
            return Ok(());
        }
        let (from, mut to) = (self.absolute(first), self.absolute(to));
        if self.is_dir(&to) {
            let name = from.rsplit('/').next().unwrap_or("");
            to = self.absolute(&format!("{}/{name}", to.trim_end_matches('/')));
        }
        if moving {
            return self.move_to(&from, &to, true);
        }
        if !recursive && self.is_dir(&from) {
            println!("cp: {first} is a folder (use cp -r)");
            return Ok(());
        }
        if !self.points_below(&from).is_empty() {
            println!("cp: the volumes mounted below {from} are not copied");
        }
        let (from, to) = (self.spot(&from)?, self.target(&to)?);
        self.transfer(&from, &to, false, true)
    }

    /// Copies or moves `from` to exactly `to`. `replace`: an existing file is overwritten and a folder joins an
    /// existing one, else a taken name is refused.
    fn transfer(&mut self, from: &Spot, to: &Spot, moving: bool, replace: bool) -> Result<()> {
        if moving {
            if from.is_root() {
                return Err(ROOT);
            }
            self.guard(from, true)?;
            if !self.mounted_list().iter().any(|(id, writable, _)| *id == from.id && *writable) {
                return Err("the source is on a read-only volume: nothing was moved");
            }
        }
        self.guard(to, false)?;
        let taken = self.has(to);
        // another spelling of the same name (case) is no other file: a rename may change it
        let respelled = taken && from.path != to.path && self.covers(from, to) && self.covers(to, from);
        let inside = !respelled && self.covers(from, to);
        if moving && from.id == to.id && !inside && (!taken || respelled) {
            let renamed = self.fs_on(from)?.rename(&from.path, &to.path)?;
            if renamed {
                return Ok(());
            }
        }
        // copying reads and writes through links: the places they lead to count
        let (source, target) = (self.resolve(from)?, self.resolve(to)?);
        if inside || respelled || self.covers(&source, &target) {
            return Err("cannot copy onto itself or into itself");
        }
        if taken && !replace {
            return Err(EXISTS);
        }
        let folder = self.is_folder(from);
        if folder && self.survey(from, 0)? && moving {
            return Err("there are symbolic links in it, which cannot be copied: nothing was moved");
        }
        let mut done = if folder { self.copy_tree(from, to, 0) } else { self.copy_file(from, to) };
        if !moving {
            return done;
        }
        // only after the copy reads back the same and has left the caches: the other disk may be a stick that is
        // pulled out next
        if done.is_ok() {
            done = self.compare(from, to, 0).and_then(|()| self.fs_on(to)?.sync());
        }
        if done.is_err() {
            if !taken {
                let _ = self.remove_tree(to); // the unfinished copy; the original is whole
            }
            return done;
        }
        self.remove_tree(from)
    }

    /// Is `path` the same place as `top` or below it, as the volume reads names?
    fn covers(&mut self, top: &Spot, path: &Spot) -> bool {
        if top.id != path.id {
            return false;
        }
        below(&top.path, &path.path) || (self.folds(top) && below(&folded(&top.path), &folded(&path.path)))
    }

    /// Looks through a folder before anything in it is changed: is there a symbolic link in it? Err if it cannot be
    /// read or is nested deeper than `MAX_DEPTH`.
    fn survey(&mut self, folder: &Spot, depth: u32) -> Result<bool> {
        if depth > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        let mut links = false;
        for entry in real(self.list_spot(folder)?) {
            links |= match entry.kind {
                Kind::Symlink(_) => true,
                Kind::Directory => self.survey(&folder.child(&entry.name), depth + 1)?,
                Kind::File => false,
            };
        }
        Ok(links)
    }

    pub fn exists(&mut self, path: &str) -> bool {
        !self.points_below(&self.absolute(path)).is_empty() || self.spot(path).is_ok_and(|spot| self.has(&spot))
    }

    pub(super) fn has(&mut self, spot: &Spot) -> bool {
        self.fs_on(spot).is_ok_and(|mut fs| fs.stat(&spot.path).is_ok())
            || self.is_folder(spot)
            || self.fs_on(spot).is_ok_and(|mut fs| fs.read_file(&spot.path).is_ok())
    }

    pub(super) fn is_dir(&mut self, path: &str) -> bool {
        !self.points_below(&self.absolute(path)).is_empty() || self.spot(path).is_ok_and(|spot| self.is_folder(&spot))
    }

    pub(super) fn is_folder(&mut self, spot: &Spot) -> bool {
        self.fs_on(spot).is_ok_and(|mut fs| fs.list(&spot.path).is_ok())
    }

    /// Prints the paths below `dir` whose names contain `pattern`, on the volumes mounted there too.
    pub(super) fn find(&mut self, dir: &str, pattern: &str, found: &mut u32, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH || *found >= 5000 {
            return Ok(());
        }
        for entry in real(self.list_dir(dir)?) {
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

    /// Adds up what is below a folder: bytes, files, folders.
    pub(super) fn measure(&mut self, path: &str, sum: &mut (u64, u64, u64), depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Ok(());
        }
        for entry in real(self.list_dir(path)?) {
            match entry.kind {
                Kind::Directory => {
                    sum.2 += 1;
                    self.measure(&format!("{}/{}", path.trim_end_matches('/'), entry.name), sum, depth + 1)?;
                }
                Kind::File => {
                    sum.1 += 1;
                    sum.0 += entry.size;
                }
                Kind::Symlink(_) => {}
            }
        }
        Ok(())
    }

    /// Copies a folder with everything in it. Links are skipped.
    fn copy_tree(&mut self, from: &Spot, to: &Spot, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        if !self.is_folder(to) {
            self.keep_folder(to)?;
            self.fs_on(to)?.mkdir(&to.path)?;
        }
        for entry in real(self.list_spot(from)?) {
            let (source, target) = (from.child(&entry.name), to.child(&entry.name));
            match entry.kind {
                Kind::Directory => self.copy_tree(&source, &target, depth + 1)?,
                Kind::File => {
                    self.guard(&target, false)?;
                    self.copy_file(&source, &target)?;
                }
                Kind::Symlink(_) => println!("skipping the link {}", source.path),
            }
        }
        Ok(())
    }

    /// Removes a file, or a folder with everything in it. Links are removed, not followed. A folder nested too deep
    /// (or made to look so) is refused before anything in it is removed.
    fn remove_tree(&mut self, spot: &Spot) -> Result<()> {
        // a link to a folder is removed itself: its target is not touched
        let parent = spot.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        let parent = Spot { id: spot.id.clone(), path: String::from(if parent.is_empty() { "/" } else { parent }) };
        let entries = self.list_spot(&parent)?;
        let is_link = entries.iter().any(|e| e.name == spot.name() && matches!(e.kind, Kind::Symlink(_)));
        if !is_link && self.is_folder(spot) {
            self.survey(spot, 0)?;
            self.empty_folder(spot, 0)?;
        }
        self.fs_on(spot)?.remove(&spot.path)
    }

    fn empty_folder(&mut self, folder: &Spot, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        for entry in real(self.list_spot(folder)?) {
            let child = folder.child(&entry.name);
            if matches!(entry.kind, Kind::Directory) {
                self.empty_folder(&child, depth + 1)?;
            }
            self.fs_on(&child)?.remove(&child.path)?;
        }
        Ok(())
    }
}

pub fn selftest() -> bool {
    below("/a", "/a")
        && below("/a", "/a/b")
        && !below("/a", "/ab")
        && !below("/a/b", "/a")
        && below("/", "/a")
        && below("", "/a") // the root as `folded` gives it
}
