//! The mount table (#16): `mount <volume> /mnt/x` attaches a volume to a path, so that one tree holds several
//! volumes. The requests of programs (Linux and Windows layers alike) go through `locate`: the path is made
//! lexical-clean first (`.` and `..` resolved, `..` at the root stays at the root), then the longest mount point
//! that is a whole-component prefix decides the volume, and the rest is the path on that volume. A `..` can never
//! climb out of a mounted volume, because the rest is cleaned again by that volume's own calls and a symbolic link
//! is only followed inside the volume that holds it. The table belongs to one console (like `held`).

use super::Files;
use super::route::split_volume;
use super::word;
use crate::block::Result;
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Most mount points of one console.
pub const MAX_POINTS: usize = 8;

/// One entry: the cleaned absolute path and the id of the volume that sits there.
pub struct Point {
    path: String,
    id: String,
}

/// Cleans an absolute path: no `.`, no empty parts, `..` removes one part (never above the root). `None` if the
/// path is not absolute or has a control character or a backslash in it (those are never part of a name here).
pub fn clean(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
        return None;
    }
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
    Some(format!("/{}", parts.join("/")))
}

/// The volume and the path on it for `path`: the longest mount point that is a prefix up to a `/` wins.
pub fn lookup<'a>(table: &'a [Point], path: &str) -> Option<(&'a str, String)> {
    lookup_in(table.iter(), path)
}

fn lookup_in<'a>(table: impl Iterator<Item = &'a Point>, path: &str) -> Option<(&'a str, String)> {
    let path = clean(path)?;
    let best = table
        .filter(|p| path == p.path || path.strip_prefix(p.path.as_str()).is_some_and(|rest| rest.starts_with('/')))
        .max_by_key(|p| p.path.len())?;
    Some((best.id.as_str(), format!("/{}", path[best.path.len()..].trim_start_matches('/'))))
}

impl Files {
    /// The volume id and the path on it that a request path names: `/@<id>/...` (route.rs) or a mount point.
    /// `None` means the current volume.
    pub fn locate(&self, path: &str) -> Option<(String, String)> {
        if let Some((id, rest)) = split_volume(path) {
            return Some((String::from(id), rest));
        }
        // a relative path (a program whose directory is inside a mount point) is made absolute first
        let path = if path.starts_with('/') { String::from(path) } else { self.absolute(path) };
        // a point whose volume is not mounted (any more) leads nowhere
        let live: Vec<&Point> = self.points.iter().filter(|p| self.is_mounted(&p.id)).collect();
        lookup_in(live.into_iter(), &path).map(|(id, rest)| (String::from(id), rest))
    }

    /// Forgets the mount points of every volume that is not mounted (any more).
    pub(super) fn prune_points(&mut self) {
        let keep: Vec<bool> = self.points.iter().map(|p| self.is_mounted(&p.id)).collect();
        let mut at = 0;
        self.points.retain(|_| {
            at += 1;
            keep[at - 1]
        });
    }

    /// Forgets the mount points of a volume that is no longer mounted.
    pub(super) fn drop_points_of(&mut self, id: Option<&str>) {
        self.points.retain(|p| id.is_some_and(|id| p.id != id));
    }

    /// `mount <volume> <path> [-w]`: the volume is mounted if it is not yet (read-only unless `-w`), put at the
    /// path, and the current volume stays the one it was.
    pub(super) fn mount_at(&mut self, name: &str, path: &str, writable: bool) -> Result<()> {
        let path = clean(&self.absolute(path)).ok_or("the mount point must be an absolute path")?;
        if path == "/" || split_volume(&path).is_some() || path.starts_with("/@") {
            return Err("that path cannot be a mount point");
        }
        if self.points.iter().any(|p| p.path == path) {
            return Err("something is mounted there already (umount <path> first)");
        }
        if self.points.len() >= MAX_POINTS {
            return Err("too many mount points (8)");
        }
        let id = self.volume_id(name)?;
        let back = self.mounted_volume.as_ref().map(|(m, _)| m.clone());
        match self.mounted_list().iter().find(|(m, _, _)| *m == id) {
            Some((_, w, _)) if *w != writable => {
                return Err("mounted the other way already (umount the volume first)");
            }
            Some(_) => {}
            None => {
                self.hold_current()?;
                if let Err(e) = self.mount_volume(&id, writable) {
                    self.promote();
                    return Err(e.reason);
                }
                if let Some(back) = back.filter(|b| *b != id) {
                    self.switch_any(&back);
                }
            }
        }
        println!("{id} is at {path}");
        self.points.push(Point { path, id });
        Ok(())
    }

    /// `umount <path>`: detaches the volume from the path; it stays mounted (`umount <volume>` unmounts it).
    pub(super) fn detach(&mut self, path: &str) -> Result<()> {
        let path = clean(&self.absolute(path)).ok_or("not a path")?;
        let at = self.points.iter().position(|p| p.path == path).ok_or("no mount point there")?;
        self.points.remove(at);
        Ok(())
    }

    pub(super) fn list_points(&self) {
        for p in &self.points {
            println!("{} at {}", p.id, p.path);
        }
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
    let at = |path: &str| lookup(&table, path).map(|(id, rest)| format!("{id}{rest}"));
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
        && split_args("d0p2 /mnt/x -w") == (String::from("d0p2"), Some(String::from("/mnt/x")), String::from("-w"))
        && split_args("d0p2 -w") == (String::from("d0p2"), None, String::from("-w"))
}
