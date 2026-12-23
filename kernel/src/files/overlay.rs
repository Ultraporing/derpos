//! The write overlay of an installed Windows (#238): what a program of that installation may not write to the volume
//! (a read-only mount, or a place outside its folders, see `winscope.rs`) goes to a DerpFS volume instead. The
//! Windows volume is not touched by it, and Windows never sees what is in it.
//!
//! The store is the folder `/winoverlay` in the root of a DerpFS volume that is mounted read-write; without one a
//! write is refused as before. It persists, keyed by the installation and the volume (their stable keys, never
//! `dXpY`). Each has two kinds of layers:
//!
//! - the shared one, for places the program may write by the rules: all programs of the installation see it,
//! - one per program for everything else: only that program sees it, so that no program can put a file (a DLL, a
//!   setting) where another one reads it and could not write it on the volume.
//!
//! A layer holds `f/<path>` (files and folders) and `d/<path>/*` (the path is deleted: what the volume, or the layer
//! below, has there stays hidden). Names are matched as NTFS matches them. Programs cannot name the store itself.

use super::Files;
use super::route::Spot;
use super::winscope::same_name;
use crate::block::Result;
use crate::fs::{DirEntry, Kind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const STORE: &str = "winoverlay";
/// The name that marks a deleted path; no Windows name can be it.
const GONE: &str = "*";

/// Where one program's changes to one path go and where they are looked for.
pub(super) struct Overlay {
    /// The place on the Windows volume (links followed).
    pub spot: Spot,
    /// The names of the path, checked: none leads anywhere but down.
    pub parts: Vec<String>,
    /// The layers, the lower one first: shared by the installation, then the program's own.
    pub layers: [Spot; 2],
}

/// What a path looks like with the layers over the volume.
pub(super) enum View {
    /// The layers say nothing: as the volume has it.
    Volume,
    /// The layers have it, at this place of the store.
    Stored(Spot, DirEntry),
    Gone,
}

/// The names of `path` as the overlay keeps them: without the dots and spaces Windows drops at their ends; `None` if a
/// name is empty then (`.`, `..`) or cannot be a Windows name.
pub(super) fn safe_parts(path: &str) -> Option<Vec<String>> {
    path.split('/')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let name = p.trim_end_matches(['.', ' ']);
            let bad = |c: char| c.is_control() || matches!(c, ':' | '*' | '\\');
            (!name.is_empty() && name.len() <= 255 && !name.contains(bad)).then(|| String::from(name))
        })
        .collect()
}

/// Is `path` (on a volume of its own) the store or in it?
pub(super) fn in_store_path(path: &str) -> bool {
    let first = path.split('/').map(|p| p.trim_end_matches(['.', ' '])).find(|p| !p.is_empty());
    first.is_some_and(|p| p.eq_ignore_ascii_case(STORE))
}

impl Files {
    /// Is `spot` part of a store? (Then no program may use it.)
    pub(super) fn in_store(&self, spot: &Spot) -> bool {
        in_store_path(&spot.path) && self.handle(&spot.id).is_ok_and(|fs| fs.name() == "DerpFS")
    }

    /// The volume the changes go to: a DerpFS volume mounted read-write that has the store folder.
    fn overlay_store(&mut self) -> Option<String> {
        let writable = self.mounted_list().into_iter().filter(|(_, writable, _)| *writable);
        let derpfs: Vec<String> =
            writable.map(|(id, ..)| id).filter(|id| self.handle(id).is_ok_and(|fs| fs.name() == "DerpFS")).collect();
        derpfs.into_iter().find(|id| {
            let root = Spot { id: id.clone(), path: format!("/{STORE}") };
            self.fs_on(&root).is_ok_and(|mut fs| fs.list(&root.path).is_ok())
        })
    }

    /// The overlay of `path` for `program`: `None` without a store, outside an installed Windows, or for a volume that
    /// has no stable name to keep the changes under.
    pub(super) fn overlay_for(&mut self, program: &str, path: &str) -> Option<Overlay> {
        let store = self.overlay_store()?;
        let spot = self.spot(path).ok()?;
        let program = self.spot(program).ok()?;
        let systems = self.systems_cached();
        let windows = |s: &super::System| s.family == super::Family::Windows;
        if spot.id == store || !systems.iter().any(|s| windows(s) && s.drives.contains(&spot.id)) {
            return None;
        }
        let system = super::installs::system_for(&systems, &program.id)
            .or_else(|| super::installs::system_for(&systems, &spot.id))?;
        let system_volume = system.drives.first()?.clone();
        let key = |files: &mut Files, id: &str| files.idents().iter().find(|i| i.id == id)?.key.clone();
        let base = format!("/{STORE}/{}/{}", key(self, &system_volume)?, key(self, &spot.id)?);
        let spot = self.resolve(&spot).ok()?;
        let parts = safe_parts(&spot.path)?;
        // the program is named by where it lies, so that its layer is the same at the next start
        let program_key = key(self, &program.id).unwrap_or_else(|| program.id.clone());
        let named = format!("{program_key}{}", program.path.to_lowercase());
        let hash = crate::crypto::sha256::sha256(named.as_bytes());
        let own: String = hash.iter().take(16).map(|b| format!("{b:02x}")).collect();
        let layer = |name: &str| Spot { id: store.clone(), path: format!("{base}/{name}") };
        Some(Overlay { spot, parts, layers: [layer("all"), layer(&own)] })
    }

    /// The entry called `name` in a folder: the same spelling first, else as NTFS compares names.
    fn entry_in(&mut self, folder: &Spot, name: &str) -> Option<DirEntry> {
        let entries = self.list_spot(folder).ok()?;
        let exact = entries.iter().position(|e| e.name == name);
        let at = exact.or_else(|| entries.iter().position(|e| same_name(&e.name, name)))?;
        entries.into_iter().nth(at)
    }

    /// Follows `parts` below `base`.
    fn walk(&mut self, base: &Spot, parts: &[String]) -> Option<(Spot, DirEntry)> {
        let mut at = base.clone();
        let mut entry = DirEntry { name: String::new(), kind: Kind::Directory, size: 0 };
        for part in parts {
            entry = self.entry_in(&at, part)?;
            at = at.child(&entry.name);
        }
        self.has(&at).then_some((at, entry))
    }

    /// Does `layer` hide what lies below it at `parts` (the path or a folder on the way is deleted)?
    pub(super) fn hides(&mut self, layer: &Spot, parts: &[String]) -> bool {
        let mut at = layer.child("d");
        for part in parts {
            let Some(entry) = self.entry_in(&at, part) else { return false };
            at = at.child(&entry.name);
            if self.entry_in(&at, GONE).is_some() {
                return true;
            }
        }
        false
    }

    pub(super) fn overlay_view(&mut self, o: &Overlay, parts: &[String]) -> View {
        for layer in o.layers.iter().rev() {
            if let Some((at, entry)) = self.walk(&layer.child("f"), parts) {
                return View::Stored(at, entry);
            }
            if self.hides(layer, parts) {
                return View::Gone;
            }
        }
        View::Volume
    }

    /// Size and kind of a path as the program sees it.
    pub(super) fn overlay_stat(&mut self, o: &Overlay, parts: &[String]) -> Option<DirEntry> {
        match self.overlay_view(o, parts) {
            View::Stored(_, entry) => Some(entry),
            View::Gone => None,
            View::Volume => {
                let spot = volume_spot(o, parts);
                self.fs_on(&spot).ok()?.stat(&spot.path).ok()
            }
        }
    }

    /// The entries of a folder as the program sees it: the volume, then each layer's deletions and files over it.
    pub(super) fn overlay_list(&mut self, o: &Overlay, parts: &[String]) -> Result<Vec<DirEntry>> {
        let listed = self.list_spot(&volume_spot(o, parts)).ok();
        let mut exists = listed.is_some();
        let mut entries = listed.unwrap_or_default();
        for layer in &o.layers {
            if self.hides(layer, parts) {
                (entries, exists) = (Vec::new(), false);
            }
            if let Some((deleted, _)) = self.walk(&layer.child("d"), parts) {
                for name in self.list_spot(&deleted).unwrap_or_default() {
                    if self.entry_in(&deleted.child(&name.name), GONE).is_some() {
                        entries.retain(|e| !same_name(&e.name, &name.name));
                    }
                }
            }
            if let Some((stored, entry)) = self.walk(&layer.child("f"), parts)
                && matches!(entry.kind, Kind::Directory)
            {
                exists = true;
                for new in super::tree::real(self.list_spot(&stored)?) {
                    match entries.iter_mut().find(|e| same_name(&e.name, &new.name)) {
                        Some(old) => (old.kind, old.size) = (new.kind, new.size),
                        None => entries.push(new),
                    }
                }
            }
        }
        if exists { Ok(entries) } else { Err("not found") }
    }

    /// The place of `tree/<parts>` in `layer`, its folders made on the way; names that are there keep their spelling.
    fn make_way(&mut self, layer: &Spot, tree: &str, parts: &[String]) -> Result<Spot> {
        // the folders of the layer itself
        let mut at = Spot { id: layer.id.clone(), path: String::from("/") };
        let layer_parts = layer.path.split('/').filter(|p| !p.is_empty()).chain([tree]).map(String::from);
        let all: Vec<String> = layer_parts.chain(parts.iter().cloned()).collect();
        for (i, part) in all.iter().enumerate() {
            let found = self.entry_in(&at, part);
            at = at.child(found.as_ref().map_or(part, |e| &e.name));
            if found.is_none() {
                self.overlay_charge(&at.id, 0, 1)?;
            }
            if found.is_none() && i + 1 < all.len() {
                self.fs_on(&at)?.mkdir(&at.path)?;
            }
        }
        Ok(at)
    }

    /// The place to write `parts` in `layer`: its folder must be one the program sees.
    pub(super) fn overlay_target(&mut self, o: &Overlay, layer: usize, parts: &[String]) -> Result<Spot> {
        let (_, parent) = parts.split_last().ok_or("this is a folder")?;
        if !parent.is_empty() && !self.overlay_stat(o, parent).is_some_and(|e| matches!(e.kind, Kind::Directory)) {
            return Err("not found");
        }
        self.make_way(&o.layers[layer], "f", parts)
    }

    /// Removes `parts` as the program sees it, a file or an empty folder.
    pub(super) fn overlay_remove(&mut self, o: &Overlay, layer: usize, parts: &[String]) -> Result<()> {
        let entry = self.overlay_stat(o, parts).filter(|_| !parts.is_empty()).ok_or("not found")?;
        if matches!(entry.kind, Kind::Directory) && !self.overlay_list(o, parts)?.is_empty() {
            return Err("folder not empty");
        }
        if let Some((stored, _)) = self.walk(&o.layers[layer].child("f"), parts) {
            self.fs_on(&stored)?.remove(&stored.path)?;
        }
        if self.overlay_stat(o, parts).is_some() {
            let mut marked: Vec<String> = parts.to_vec();
            marked.push(String::from(GONE));
            let marker = self.make_way(&o.layers[layer], "d", &marked)?;
            self.fs_on(&marker)?.write_file(&marker.path, &[])?;
        }
        Ok(())
    }
}

/// The place of `parts` on the Windows volume.
pub(super) fn volume_spot(o: &Overlay, parts: &[String]) -> Spot {
    Spot { id: o.spot.id.clone(), path: format!("/{}", parts.join("/")) }
}

/// Checks of the names, for `selftest`.
pub fn selftest() -> bool {
    let parts = |p: &str| safe_parts(p).map(|v| v.join("/"));
    parts("/Games/One/a.txt").as_deref() == Some("Games/One/a.txt")
        && parts("//a./b . ").as_deref() == Some("a/b")
        && parts("/a/../b").is_none()
        && parts("/a/./b").is_none()
        && parts("/a/.. /b").is_none()
        && parts("/a\\..\\b").is_none()
        && parts("/a:stream").is_none()
        && parts("/*").is_none()
        && in_store_path("/WinOverlay./x")
        && in_store_path("//winoverlay")
        && !in_store_path("/a/winoverlay")
        && super::overlaylimit::parse_limit(b" 3\n") == Some(3 << 20)
        && super::overlaylimit::parse_limit(b"-1").is_none()
        && super::overlaylimit::parse_limit(b"99999999999999999").is_none()
}
