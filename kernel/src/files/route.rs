//! Where a path leads: `Files::spot` turns every path of the shell, the explorer and the programs into a volume and
//! the path on it (`Spot`), and all file calls work on that. This is the one place that looks at the mount table
//! (mounttab.rs), so no command has to know about mount points. Boot file guard, private files and symbolic links
//! are decided on the volume's own path: a link never leads to another volume.
//!
//! Programs can name a volume as well: `/@d0p2/Users/x` is `/Users/x` on the volume `d0p2` (#74). The Windows layer
//! writes such paths for drive letters other than its own (it knows the letters of the installation it runs under,
//! see `installs.rs`). In the shell and the explorer `@d0p2` is an ordinary name: a folder that a foreign disk calls
//! so must not lead anywhere else.

use super::mounttab::{lookup, normalize};
use super::{Files, shared};
use crate::block::Result;
use crate::fs::{FileSystem, Kind};
use crate::sync::MutexGuard;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const NOT_MOUNTED: &str = "that volume is not mounted";

/// A place on a mounted volume: the volume's id and the absolute, normalized path on it.
#[derive(Clone)]
pub struct Spot {
    pub(super) id: String,
    pub(super) path: String,
}

impl Spot {
    pub(super) fn child(&self, name: &str) -> Spot {
        Spot { id: self.id.clone(), path: format!("{}/{name}", self.path.trim_end_matches('/')) }
    }

    pub(super) fn is_root(&self) -> bool {
        self.path == "/"
    }

    /// The last name of the path (empty for the root).
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }
}

/// The volume id and the path on it, if `path` starts with `/@<id>/` (or is exactly `/@<id>`).
pub fn split_volume(path: &str) -> Option<(&str, String)> {
    let rest = path.strip_prefix("/@")?;
    let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let valid = id.starts_with('d') && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    valid.then(|| (id, alloc::format!("/{tail}")))
}

/// The path of `rest` on volume `id`, as `split_volume` takes it apart.
pub fn volume_path(id: &str, rest: &str) -> String {
    alloc::format!("/@{id}/{}", rest.trim_start_matches('/'))
}

/// How two names on one volume relate: 2 the same spelling, 1 the same up to case (on a volume that folds case), 0 not.
pub fn names_match(case_sensitive: bool, a: &str, b: &str) -> u8 {
    let lower = |p: &str| p.chars().flat_map(char::to_lowercase).collect::<String>();
    match (a == b, case_sensitive) {
        (true, _) => 2,
        (false, false) if lower(a) == lower(b) => 1,
        _ => 0,
    }
}

impl Files {
    /// The place a path means, relative or absolute. A volume that a program names and that nothing mounted yet is
    /// mounted read-only.
    pub(super) fn spot(&mut self, path: &str) -> Result<Spot> {
        self.drop_stale();
        let spot = self.place(path)?;
        if self.program && !self.is_mounted(&spot.id) && split_volume(&self.absolute(path)).is_some() {
            self.mount_aside(&spot.id)?;
        }
        if self.program && self.in_store(&spot) {
            return Err(super::guard::PRIVATE);
        }
        Ok(spot)
    }

    /// As `spot`, but mounts nothing.
    pub(super) fn place(&self, path: &str) -> Result<Spot> {
        let path = self.absolute(path);
        if self.program
            && let Some((id, rest)) = split_volume(&path)
        {
            return Ok(Spot { id: String::from(id), path: rest });
        }
        let (current, _) = self.mounted_volume.as_ref().ok_or("nothing mounted")?;
        Ok(match lookup(&self.points, &path) {
            Some((id, rest)) => Spot { id: String::from(id), path: rest },
            None => Spot { id: current.clone(), path },
        })
    }

    /// The place of a path for later (the explorer's clipboard): it stays on its volume whatever is current then.
    pub fn spot_of(&mut self, path: &str) -> Result<Spot> {
        self.spot(path)
    }

    /// The volume a path is on and whether it is writable.
    pub fn volume_at(&self, path: &str) -> Option<(String, bool)> {
        let spot = self.place(path).ok()?;
        self.mounted_list().into_iter().find(|(id, ..)| *id == spot.id).map(|(id, writable, _)| (id, writable))
    }

    pub(super) fn handle(&self, id: &str) -> Result<&shared::Handle> {
        match &self.mounted_volume {
            Some((current, _)) if current == id => self.mounted.as_ref().ok_or("nothing mounted"),
            _ => self.held.iter().find(|h| h.id() == id).and_then(|h| h.handle()).ok_or(NOT_MOUNTED),
        }
    }

    /// The file system of a place for one call, under its volume's lock (shared.rs): no other call of this `Files`
    /// can run while it is held.
    pub(super) fn fs_on(&mut self, spot: &Spot) -> Result<MutexGuard<'_, Box<dyn FileSystem>>> {
        self.drop_stale();
        self.handle(&spot.id)?.lock()
    }

    /// Runs `call` on a place; if it fails, once more where the symbolic links of the path lead. Links are followed
    /// only then: no driver follows one by itself, and following first would list every folder of the path for every
    /// piece of a file. `content`: the call reads the file, which a program may not do with DerpOS's own files.
    pub(super) fn follow<T>(
        &mut self,
        spot: &Spot,
        content: bool,
        mut call: impl FnMut(&mut dyn FileSystem, &str) -> Result<T>,
    ) -> Result<T> {
        if content {
            self.keep_private(spot)?;
        }
        let first = call(&mut **self.fs_on(spot)?, &spot.path);
        if first.is_ok() {
            return first;
        }
        let resolved = self.resolve(spot)?;
        if resolved.path == spot.path {
            return first;
        }
        if content {
            self.keep_private(&resolved)?;
        }
        call(&mut **self.fs_on(&resolved)?, &resolved.path)
    }

    /// Whether two paths of a program name the same place: 2 the same spelling, 1 another spelling (case), 0 not.
    pub fn same_place(&mut self, a: &str, b: &str) -> u8 {
        let (Ok(a), Ok(b)) = (self.spot(a), self.spot(b)) else {
            return if self.absolute(a) == self.absolute(b) { 2 } else { 0 };
        };
        if a.id != b.id {
            return 0;
        }
        // only a volume that folds case sees two spellings as one place: ask its file system
        names_match(a.path == b.path || !self.folds(&a), &a.path, &b.path)
    }

    /// Are two paths on one volume?
    pub fn same_volume(&mut self, a: &str, b: &str) -> Result<bool> {
        Ok(self.spot(a)?.id == self.spot(b)?.id)
    }

    /// Does the volume see names that differ only in case as one name? (Yes if it cannot be asked.)
    pub(super) fn folds(&mut self, spot: &Spot) -> bool {
        self.fs_on(spot).map(|fs| !fs.case_sensitive()).unwrap_or(true)
    }

    /// Follows the symbolic links in a path, inside its volume; the path itself if there are none
    /// (or the part that cannot be looked up: the caller's error stands).
    pub(super) fn resolve(&mut self, spot: &Spot) -> Result<Spot> {
        let mut path = spot.path.clone();
        let at = |path: String| Spot { id: spot.id.clone(), path };
        if !self.fs_on(spot)?.links() {
            return Ok(at(path)); // no listing of every folder on the way, for every piece of a file read
        }
        'again: for _ in 0..16 {
            let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
            let mut prefix = String::new();
            for (i, part) in parts.iter().enumerate() {
                let next = format!("{prefix}/{part}");
                // one name at a time: a listing would read every inode of the folder, for every piece of a file
                let Ok(entry) = self.fs_on(spot)?.stat(&next) else { return Ok(at(path)) };
                match entry.kind {
                    Kind::Symlink(target) if !target.is_empty() => {
                        let base = if target.starts_with('/') { target } else { format!("{prefix}/{target}") };
                        path = normalize(&format!("{base}/{}", parts[i + 1..].join("/")));
                        continue 'again;
                    }
                    _ => {}
                }
                prefix = next;
            }
            let found = at(path);
            return if self.program && self.in_store(&found) { Err(super::guard::PRIVATE) } else { Ok(found) };
        }
        Err("too many levels of symbolic links")
    }

    /// Mounts volume `id` read-only in the background: a drive of the program's installation that nothing mounted
    /// yet. The current volume stays the one it was.
    fn mount_aside(&mut self, id: &str) -> Result<()> {
        crate::session::require(crate::session::Right::Mount).map_err(|_| NOT_MOUNTED)?;
        self.sync_volumes();
        self.mount_keeping(id, false).map_err(|_| NOT_MOUNTED)
    }

    /// Mounts volume `id` besides the current one, which stays current whether that works or not.
    pub(super) fn mount_keeping(&mut self, id: &str, writable: bool) -> Result<()> {
        let back = self.mounted_volume.as_ref().map(|(m, _)| m.clone());
        self.hold_current()?;
        let mounted = self.mount_volume(id, writable).map(|_| ()).map_err(|e| e.reason);
        if let Some(back) = back.filter(|b| self.mounted_volume.as_ref().is_none_or(|(m, _)| m != b)) {
            self.switch_any(&back);
        }
        mounted
    }

    /// Makes the held volume `id` current whatever its writability; the current one goes to the background.
    fn switch_any(&mut self, id: &str) -> Option<()> {
        let at = self.held.iter().position(|h| h.id() == id)?;
        if self.held[at].is_stale() {
            return None;
        }
        let h = self.held.remove(at);
        if let Some(current) = self.take_current() {
            self.held.push(current);
        }
        self.put_current(h);
        Some(())
    }
}

pub fn selftest() -> bool {
    split_volume("/@d0p2/Users/x") == Some(("d0p2", String::from("/Users/x")))
        && split_volume("/@d1p1") == Some(("d1p1", String::from("/")))
        && split_volume("/@x/a").is_none()
        && split_volume("/@d0p2\\a/b").is_none()
        && split_volume("/home/@d0p1").is_none()
        && split_volume("/@/a").is_none()
        && volume_path("d0p2", "/a/b") == "/@d0p2/a/b"
}
