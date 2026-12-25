//! Several mounted volumes (#38): one is current (paths, `ls`, the explorer mean it), the others stay mounted in
//! the background, each with its own driver, cache and claim (`claims`), and `mount <name>` switches to one of them
//! without reading the disk again. The setting `Storage.Mount` mounts a list this way at the start.
//!
//! One rule keeps every older check right: while anything is mounted, a volume is current. So "nothing mounted"
//! (`mounted_name()` is None) still means no volume at all, which the writers of the boot partition rely on.

use super::shared::Handle;
use super::{Files, claims};
use crate::block::Result;
use crate::println;
use alloc::string::String;
use alloc::vec::Vec;

/// Most volumes held in the background besides the current one (each keeps a driver and its cache in memory).
pub const MAX_HELD: usize = 7;

/// A mounted volume that is not the current one.
pub struct Held {
    fs: Handle,
    id: String,
    writable: bool,
    boot: bool,
    medium: Option<(usize, u32)>,
    cwd: String,
}

impl Held {
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// The file system, unless the medium is not the mounted one any more.
    pub(super) fn handle(&self) -> Option<&Handle> {
        (!self.stale()).then_some(&self.fs)
    }

    pub(super) fn move_cwd(&mut self, to: impl Fn(&str) -> String) {
        self.cwd = to(&self.cwd);
    }

    pub(super) fn is_stale(&self) -> bool {
        self.stale()
    }

    /// Its medium (optical disc, floppy) was changed or taken out since it was mounted, or the desktop that lent it
    /// to this terminal unmounted it (shared.rs).
    fn stale(&self) -> bool {
        self.fs.gone()
            || self.medium.is_some_and(|(disk, medium)| {
                crate::block::devices().get(disk).and_then(|d| d.medium()) != Some(medium)
            })
    }

    /// The same volume for a terminal window, which does not own it (shared.rs).
    pub(super) fn borrow(&self) -> Held {
        Held {
            fs: self.fs.borrow(),
            id: self.id.clone(),
            writable: self.writable,
            boot: self.boot,
            medium: self.medium,
            cwd: String::from("/"),
        }
    }

    /// Writes back and lets go of the volume (its claim only after writing back, and only if this console owns it).
    fn close(self) -> Result<()> {
        let stale = self.stale();
        if stale && !self.fs.gone() {
            println!("{}: the medium was changed or removed, unmounted", self.id);
        }
        // nothing is written to another medium
        let result = self.fs.close(!stale);
        claims::release_one(&self.id);
        result
    }
}

impl Files {
    /// Every mounted volume: id, writable, current. The current one first.
    pub fn mounted_list(&self) -> Vec<(String, bool, bool)> {
        let current = self.mounted_volume.iter().map(|(id, w)| (id.clone(), *w, true));
        current.chain(self.held.iter().map(|h| (h.id.clone(), h.writable, false))).collect()
    }

    /// Is this volume id mounted, current or in the background?
    pub fn is_mounted(&self, id: &str) -> bool {
        self.mounted_volume.as_ref().is_some_and(|(m, _)| m == id) || self.held.iter().any(|h| h.id == id)
    }

    /// Is the boot volume mounted anywhere on this console (current or in the background)?
    pub fn boot_mounted_anywhere(&self) -> bool {
        self.mounted_boot || self.held.iter().any(|h| h.boot)
    }

    /// Is `id` the mounted boot volume?
    pub(super) fn is_boot_volume(&self, id: &str) -> bool {
        match &self.mounted_volume {
            Some((current, _)) if current == id => self.mounted_boot,
            _ => self.held.iter().any(|h| h.id == id && h.boot),
        }
    }

    pub(super) fn take_current(&mut self) -> Option<Held> {
        let fs = self.mounted.take()?;
        let (id, writable) = self.mounted_volume.take().unwrap_or_default();
        Some(Held {
            fs,
            id,
            writable,
            boot: core::mem::take(&mut self.mounted_boot),
            medium: self.medium.take(),
            cwd: core::mem::replace(&mut self.cwd, String::from("/")),
        })
    }

    pub(super) fn put_current(&mut self, h: Held) {
        self.mounted = Some(h.fs);
        self.mounted_volume = Some((h.id, h.writable));
        self.mounted_boot = h.boot;
        self.medium = h.medium;
        self.cwd = h.cwd;
    }

    /// Nothing is current: the first held volume whose medium is still there becomes current.
    pub(super) fn promote(&mut self) {
        while self.mounted.is_none() && !self.held.is_empty() {
            let h = self.held.remove(0);
            if h.stale() {
                let _ = h.close();
            } else {
                println!("now on {}", h.id);
                self.put_current(h);
            }
        }
        self.prune_points();
    }

    /// The current volume goes to the background, so that the next mount does not replace it.
    pub(super) fn hold_current(&mut self) -> Result<()> {
        if self.mounted.is_some() && self.held.len() >= MAX_HELD {
            return Err("too many volumes mounted (8): unmount one first");
        }
        if let Some(h) = self.take_current() {
            self.held.push(h);
        }
        Ok(())
    }

    /// If `id` is held in the background: with the same writability it becomes current (the current one goes to
    /// the background) and the file system's name is returned; with another it is unmounted, for a new mount.
    pub(super) fn switch_to(&mut self, id: &str, writable: bool) -> Option<Result<&'static str>> {
        let at = self.held.iter().position(|h| h.id == id)?;
        let h = self.held.remove(at);
        if h.writable != writable || h.stale() {
            let closed = h.close();
            self.prune_points();
            return closed.err().map(Err);
        }
        let name = h.fs.name();
        if let Some(current) = self.take_current() {
            self.held.push(current);
        }
        self.put_current(h);
        Some(Ok(name))
    }

    /// Switches to a volume held read-write, if its medium is still the mounted one, and returns the file system's
    /// name. Nothing is mounted here: a changed medium is never opened for writing without being asked for.
    pub fn show_held_writable(&mut self, id: &str) -> Option<&'static str> {
        self.held.iter().any(|h| h.id == id && h.writable && !h.stale()).then_some(())?;
        self.switch_to(id, true)?.ok()
    }

    /// Writes back and unmounts the current volume only; nothing is promoted (a mount follows).
    pub(super) fn unmount_current_only(&mut self) -> Result<()> {
        let result = match self.take_current() {
            Some(h) => h.close(),
            None => Ok(()),
        };
        self.prune_points();
        result
    }

    /// Unmounts one volume (current or in the background); when it was current, the next mounted one takes over.
    pub fn unmount_volume(&mut self, name: &str) -> Result<()> {
        let id = self.volume_id(name)?;
        self.drop_points_of(Some(&id));
        if self.mounted_volume.as_ref().is_some_and(|(m, _)| *m == id) {
            let result = self.unmount_current_only();
            self.promote();
            return result;
        }
        let at = self.held.iter().position(|h| h.id == id).ok_or("that volume is not mounted")?;
        self.held.remove(at).close()
    }

    /// Writes back and unmounts the volumes held in the background (`unmount` does the current one).
    pub(super) fn unmount_held(&mut self) -> Result<()> {
        let mut result = Ok(());
        for h in core::mem::take(&mut self.held) {
            let done = h.close();
            if result.is_ok() {
                result = done;
            }
        }
        self.prune_points();
        result
    }

    /// `mount` without a volume: what is mounted.
    pub(super) fn list_mounted(&mut self) {
        let list = self.mounted_list();
        if list.is_empty() {
            println!("nothing mounted (mount <volume from lsblk> [-w])");
        }
        for (id, writable, current) in list {
            let shown = self.display_name(&id);
            let named = if shown == id { String::new() } else { alloc::format!(" {shown}") };
            let rw = if writable { "read-write" } else { "read-only" };
            println!("{id}{named}  {rw}{}", if current { "  [current]" } else { "" });
        }
        self.list_points();
    }
}
