//! One mounted volume, shared by the desktop's console and its terminal windows (issue #24, docs/terminals.md).
//!
//! The volumes at the desktop's mount points (mounttab.rs) are shared in the same way as the current one.
//!
//! The `Files` that mounted a volume owns it: it holds the claim (`claims`) and is the only one that writes it back
//! and lets it go. A terminal window opened on the desktop borrows the same driver and cache (and with them the
//! mount mode), so a volume mounted read-write before `gui` is read-write in every terminal, and two drivers never
//! cache one disk. Each user keeps its own current folder. Every access takes the volume's own lock (a sleeping
//! `Mutex`, one per volume, held for one file system call), so terminals and the explorer take turns on the same
//! volume while other volumes are not held up.
//!
//! When the owner unmounts, it marks the volume as gone under its lock before it writes back and drops the claim:
//! no borrower can reach the driver afterwards (`lock` refuses), so nothing is written once the claim is gone.

use super::Files;
use super::held::Held;
use super::mounttab::Point;
use crate::block::Result;
use crate::fs::FileSystem;
use crate::sync::{Mutex, MutexGuard};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// The desktop's current volume and its mount points, handed to a terminal window when it opens.
pub struct Shared {
    handle: Handle,
    id: String,
    writable: bool,
    boot: bool,
    medium: Option<(usize, u32)>,
    /// The desktop's mount points and the other volumes that sit there (mounttab.rs).
    points: Vec<Point>,
    others: Vec<Held>,
}

impl Files {
    /// The current volume for a terminal window of the desktop: the same driver and cache, the same mount mode.
    pub fn share_current(&self) -> Option<Shared> {
        let (id, writable) = self.mounted_volume.clone()?;
        let handle = self.mounted.as_ref()?.borrow();
        let others = self.held.iter().filter(|h| self.points.iter().any(|p| p.is_of(h.id())));
        Some(Shared {
            handle,
            id,
            writable,
            boot: self.mounted_boot,
            medium: self.medium,
            points: self.points.clone(),
            others: others.map(Held::borrow).collect(),
        })
    }

    /// Takes a volume of `share_current` as the current one, if nothing is mounted here yet. No claim: the owner
    /// holds it, and unmounting it here only drops this terminal's use of it.
    pub fn adopt(&mut self, shared: Shared) {
        if self.mounted.is_some() || shared.handle.gone() {
            return;
        }
        self.mounted = Some(shared.handle);
        self.mounted_volume = Some((shared.id, shared.writable));
        self.mounted_boot = shared.boot;
        self.medium = shared.medium;
        self.held.extend(shared.others);
        self.points = shared.points;
        self.prune_points();
    }
}

/// A mounted file system with its lock.
pub struct Volume {
    fs: Mutex<Box<dyn FileSystem>>,
    /// The driver's name, read without the lock (prompt, `mount`).
    name: &'static str,
    /// The owner has unmounted it: the driver must not be used any more.
    gone: AtomicBool,
}

/// What a `Files` holds of a mounted volume: the volume and whether this `Files` mounted it.
pub struct Handle {
    volume: Arc<Volume>,
    owner: bool,
}

impl Handle {
    /// A volume this `Files` has just mounted (and claimed).
    pub fn new(fs: Box<dyn FileSystem>) -> Handle {
        let name = fs.name();
        Handle { volume: Arc::new(Volume { fs: Mutex::new(fs), name, gone: AtomicBool::new(false) }), owner: true }
    }

    /// The same volume for another `Files` (a terminal window), which does not own it.
    pub fn borrow(&self) -> Handle {
        Handle { volume: self.volume.clone(), owner: false }
    }

    pub fn name(&self) -> &'static str {
        self.volume.name
    }

    pub fn owner(&self) -> bool {
        self.owner
    }

    /// The owner has unmounted it.
    pub fn gone(&self) -> bool {
        self.volume.gone.load(Ordering::Acquire)
    }

    /// The file system for one call; Err if the owner has unmounted it meanwhile.
    pub fn lock(&self) -> Result<MutexGuard<'_, Box<dyn FileSystem>>> {
        let fs = self.volume.fs.lock();
        // looked at under the lock: the owner sets it under the lock, so no call starts after it was written back
        if self.gone() {
            return Err("nothing mounted (the desktop unmounted the volume)");
        }
        Ok(fs)
    }

    /// The file system if nobody uses it right now (Tab completion does not wait behind a long copy).
    pub fn try_lock(&self) -> Option<MutexGuard<'_, Box<dyn FileSystem>>> {
        self.volume.fs.try_lock().filter(|_| !self.gone())
    }

    /// Lets go of the volume and writes back what is cached (unless `write` is false: the medium was changed). The
    /// owner also marks it as gone for the borrowers; the caller drops the claim after this. A borrower leaves the
    /// volume mounted for the others (what it wrote is on the disk once it has closed).
    pub fn close(self, write: bool) -> Result<()> {
        let mut fs = self.volume.fs.lock();
        let was_gone = if self.owner { self.volume.gone.swap(true, Ordering::AcqRel) } else { self.gone() };
        if was_gone || !write { Ok(()) } else { fs.sync() }
    }
}
