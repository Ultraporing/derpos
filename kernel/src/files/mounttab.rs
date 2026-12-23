//! The mount table (#16): `mount <volume> /mnt/x` attaches a volume to a path, so that one tree holds several
//! volumes. Every path of the shell, the explorer and the programs goes through it (`Files::spot`, route.rs): the
//! path is normalized first (`.` and `..` resolved, `..` at the root stays at the root), then the longest mount
//! point that is a whole-component prefix decides the volume, and the rest is the path on that volume. A symbolic
//! link is only followed inside the volume that holds it, so neither it nor a `..` in it leaves a mounted volume.
//! The table belongs to one console (like `held`); a terminal window of the desktop starts with the desktop's.

use super::Files;
use super::word;
use crate::block::Result;
use crate::fs::{DirEntry, Kind};
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Most mount points of one console.
pub const MAX_POINTS: usize = 8;

/// One entry: the cleaned absolute path and the id of the volume that sits there.
#[derive(Clone)]
pub struct Point {
    path: String,
    id: String,
}

impl Point {
    /// Does the volume `id` sit there?
    pub(super) fn is_of(&self, id: &str) -> bool {
        self.id == id
    }
}

/// Takes the `.`, the empty parts and the `..` (each with the part before it, never above the root) out of an
/// absolute path.
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The normalized path of a mount point. `None` if it is not absolute or has a control character, a backslash or a
/// comma (which separates the volumes of `Storage.Mount`) in it.
pub fn clean(path: &str) -> Option<String> {
    let plain = path.starts_with('/') && !path.bytes().any(|b| b < 0x20 || matches!(b, 0x7f | b'\\' | b','));
    plain.then(|| normalize(path))
}

/// What is left of `path` below `top` (both normalized): empty for `top` itself, else it starts with a `/`.
fn rest_below<'a>(top: &str, path: &'a str) -> Option<&'a str> {
    path.strip_prefix(top.trim_end_matches('/')).filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The volume and the path on it for a normalized `path`: the longest mount point that is a prefix up to a `/` wins.
pub fn lookup<'a>(table: &'a [Point], path: &str) -> Option<(&'a str, String)> {
    let found = table.iter().filter_map(|p| rest_below(&p.path, path).map(|rest| (p, rest)));
    let (point, rest) = found.max_by_key(|(p, _)| p.path.len())?;
    Some((point.id.as_str(), if rest.is_empty() { String::from("/") } else { String::from(rest) }))
}

/// The names directly below the folder `path` that lead to mount points, each once.
fn names_below(table: &[Point], path: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for point in table {
        let next = rest_below(path, &point.path).and_then(|rest| rest.split('/').nth(1)).unwrap_or("");
        if !next.is_empty() && !names.iter().any(|n| n == next) {
            names.push(String::from(next));
        }
    }
    names
}

/// A listing with the mount points in it: they hide entries of the same name.
pub fn with_points(mut entries: Vec<DirEntry>, points: Vec<String>) -> Vec<DirEntry> {
    entries.retain(|e| !points.contains(&e.name));
    entries.extend(points.into_iter().map(|name| DirEntry { name, kind: Kind::Directory, size: 0 }));
    entries
}

/// The folder `cwd` after the table changed from `before` to `after`: the root if it was on a volume that is not
/// there any more (a relative path must not suddenly mean the folder below the mount point).
fn folder_after(before: &[Point], after: &[Point], cwd: &str) -> String {
    let same = lookup(before, cwd) == lookup(after, cwd);
    String::from(if same { cwd } else { "/" })
}

impl Files {
    /// The names in the folder `path` (absolute) that lead to mount points; empty if there are none below it.
    pub(super) fn points_below(&self, path: &str) -> Vec<String> {
        names_below(&self.points, path)
    }

    /// Is a mount point at `path` (absolute) or below it?
    pub(super) fn holds_point(&self, path: &str) -> bool {
        self.points.iter().any(|p| rest_below(path, &p.path).is_some())
    }

    /// Keeps only the mount points that `keep` wants; whoever stands in one that goes is put to the root.
    fn retain_points(&mut self, keep: impl Fn(&Point) -> bool) {
        if self.points.iter().all(&keep) {
            return;
        }
        let before = core::mem::take(&mut self.points);
        self.points = before.iter().filter(|p| keep(p)).cloned().collect();
        self.cwd = folder_after(&before, &self.points, &self.cwd);
        for held in &mut self.held {
            held.move_cwd(|cwd| folder_after(&before, &self.points, cwd));
        }
    }

    /// Runs `mount`, which may unmount volume `id` and mount it again (another mode): if it is mounted afterwards, its
    /// mount points are kept, for the user asked for the change of mode only. Returns those that are gone. A volume
    /// that is really unmounted, or whose medium was changed, takes its points with it: a later mount does not get
    /// them back.
    pub fn keeping_points<T>(&mut self, id: &str, mount: impl FnOnce(&mut Files) -> T) -> (T, Vec<String>) {
        self.drop_stale();
        let live = self.handle(id).is_ok();
        let before = self.points.clone();
        let result = mount(self);
        if live && self.is_mounted(id) {
            let mounted = self.mounted_list();
            self.points = before.into_iter().filter(|p| mounted.iter().any(|(m, ..)| *m == p.id)).collect();
            return (result, Vec::new());
        }
        let gone = before.into_iter().filter(|p| p.id == id).map(|p| p.path);
        let gone = gone.filter(|path| !self.points.iter().any(|p| p.path == *path)).collect();
        (result, gone)
    }

    /// Forgets the mount points of every volume that is not mounted (any more).
    pub(super) fn prune_points(&mut self) {
        let mounted = self.mounted_list();
        self.retain_points(|p| mounted.iter().any(|(id, ..)| *id == p.id));
    }

    /// Forgets the mount points of a volume that is no longer mounted (`None`: all).
    pub(super) fn drop_points_of(&mut self, id: Option<&str>) {
        self.retain_points(|p| id.is_some_and(|id| p.id != id));
    }

    /// `mount <volume> <path> [-w]`: the volume is mounted if it is not yet (read-only unless `-w`), put at the
    /// path, and the current volume stays the one it was.
    pub(super) fn mount_at(&mut self, name: &str, path: &str, writable: bool) -> Result<()> {
        let path = point_path(&self.absolute(path))?;
        if self.points.iter().any(|p| p.path == path) {
            return Err("something is mounted there already (umount <path> first)");
        }
        if self.points.len() >= MAX_POINTS {
            return Err("too many mount points (8)");
        }
        let id = self.volume_id(name)?;
        match self.mounted_list().iter().find(|(m, _, _)| *m == id) {
            Some((_, w, _)) if *w != writable => {
                return Err("mounted the other way already (umount the volume first)");
            }
            Some(_) => {}
            None => self.mount_keeping(&id, writable)?,
        }
        println!("{id} is at {path}");
        self.points.push(Point { path, id });
        Ok(())
    }

    /// `umount <path>`: detaches the volume from the path; it stays mounted (`umount <volume>` unmounts it).
    pub(super) fn detach(&mut self, path: &str) -> Result<()> {
        let path = clean(&self.absolute(path)).ok_or("not a path")?;
        if !self.points.iter().any(|p| p.path == path) {
            return Err("no mount point there");
        }
        self.retain_points(|p| p.path != path);
        Ok(())
    }

    pub(super) fn list_points(&self) {
        for p in &self.points {
            println!("{} at {}", p.id, p.path);
        }
    }
}

/// Checks and normalizes the path of a mount point.
pub fn point_path(path: &str) -> Result<String> {
    let path = clean(path).ok_or("a mount point is an absolute path without backslash and comma")?;
    // `/@` starts a volume in the paths of programs (route.rs)
    if path == "/" || path.starts_with("/@") { Err("that path cannot be a mount point") } else { Ok(path) }
}

/// One entry of the setting `Storage.Mount`: `<volume> [<path>] [-w]`. The volume may be an alias with spaces, which
/// has no slash in it. Returns the volume, the path and whether it is writable.
pub fn split_entry(entry: &str) -> (&str, Option<&str>, bool) {
    let (rest, writable) = entry.trim().strip_suffix(" -w").map_or((entry.trim(), false), |rest| (rest.trim(), true));
    match rest.find(" /") {
        Some(at) => (rest[..at].trim(), Some(rest[at..].trim()), writable),
        None => (rest, None, writable),
    }
}

/// Parses `<volume> [<path>] [-w]` of `mount`; the path is the word that starts with `/`.
pub fn split_args(mut args: &str) -> (String, Option<String>, String) {
    let name = String::from(word(&mut args));
    let second = word(&mut args);
    if second.starts_with('/') {
        (name, Some(String::from(second)), String::from(word(&mut args)))
    } else {
        (name, None, String::from(second))
    }
}

pub fn selftest() -> bool {
    let p = |path: &str, id: &str| Point { path: String::from(path), id: String::from(id) };
    let table = [p("/mnt/a", "d0p2"), p("/mnt/a/deep", "d1p1"), p("/mnt/ab", "d2p1")];
    let at = |path: &str| lookup(&table, &normalize(path)).map(|(id, rest)| format!("{id}{rest}"));
    clean("/a/./b//../c") == Some(String::from("/a/c"))
        && clean("/../..") == Some(String::from("/"))
        && clean("rel").is_none()
        && clean("/a\\b").is_none()
        && at("/mnt/a") == Some(String::from("d0p2/"))
        && at("/mnt/a/x/y") == Some(String::from("d0p2/x/y"))
        && at("/mnt/a/deep/f") == Some(String::from("d1p1/f"))
        && at("/mnt/ab/f") == Some(String::from("d2p1/f"))
        && at("/mnt/abc").is_none() // not a whole component
        && at("/mnt/a/../x").is_none() // `..` leaves the mount point before the lookup
        && at("/mnt/a/deep/../../../etc").is_none()
        && at("/mnt/a/../../mnt/ab/z") == Some(String::from("d2p1/z"))
        && at("/other").is_none()
        && names_below(&table, "/") == ["mnt"]
        && names_below(&table, "/mnt") == ["a", "ab"]
        && names_below(&table, "/mnt/a") == ["deep"]
        && names_below(&table, "/mnt/ab").is_empty()
        && folder_after(&table, &table[1..], "/mnt/a/x") == "/"
        && folder_after(&table, &table[1..], "/mnt/a/deep/x") == "/mnt/a/deep/x"
        && folder_after(&table, &[], "/home") == "/home"
        && split_entry("My Games /mnt/my games -w") == ("My Games", Some("/mnt/my games"), true)
        && split_entry("d0p2 -w") == ("d0p2", None, true)
        && split_entry("/etc") == ("/etc", None, false)
        && point_path("/mnt/").is_ok_and(|p| p == "/mnt")
        && point_path("/mnt/..").is_err()
        && point_path("/@d0p1").is_err()
        && split_args("d0p2 /mnt/x -w") == (String::from("d0p2"), Some(String::from("/mnt/x")), String::from("-w"))
        && split_args("d0p2 -w") == (String::from("d0p2"), None, String::from("-w"))
}
