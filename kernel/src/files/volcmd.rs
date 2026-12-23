//! Mounting by the shell: `mount`, `mkfs`, `lsblk` and the mount of the setting `Storage.Mount` at the start. A
//! volume is named by its id (`d1p2`), its alias or its label (`names::resolve`).

use super::{DRIVERS, Files, word};
use crate::block::Result;
use crate::{block, derpfs, print, println};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const REPLAY: &str = "ext4 journal needs recovery: not replayed at start, mount it with -w by hand";

impl Files {
    /// Mounts the volumes of the setting `Storage.Mount`, if it names any and nothing is mounted: the first becomes
    /// the current one, the others stay mounted in the background (`held`). With a login this happens when
    /// somebody has logged in. An entry with a path (`Games /mnt/games`) becomes a mount point (mounttab.rs). A
    /// volume that is missing or refused is reported and skipped.
    pub fn mount_at_start(&mut self) {
        let target = crate::settings::get().mount;
        let allowed = crate::session::gate() == crate::session::Gate::Open || crate::session::logged_in().is_some();
        if target.is_empty() || !allowed || self.mounted.is_some() {
            return;
        }
        // the last first, so that the first one of the list ends up current
        let entries = target.split(',').map(str::trim).filter(|e| !e.is_empty());
        let (points, volumes): (Vec<&str>, Vec<&str>) =
            entries.partition(|e| super::mounttab::split_entry(e).1.is_some());
        for entry in volumes.into_iter().rev() {
            let (name, _, writable) = super::mounttab::split_entry(entry);
            if writable && self.replay_pending(name) {
                println!("mount at start ({entry}): {REPLAY}");
                continue;
            }
            let held = self.hold_current().and_then(|_| self.mount_named(name, writable));
            if let Err(e) = held {
                println!("mount at start ({entry}): {e}");
                self.promote();
            }
        }
        // then what is attached to a path of the tree; without a volume of the first kind the first of these is current
        for entry in points {
            if let (name, Some(path), writable) = super::mounttab::split_entry(entry) {
                if writable && self.replay_pending(name) {
                    println!("mount at start ({entry}): {REPLAY}");
                } else if let Err(e) = self.mount_at(name, path, writable) {
                    println!("mount at start ({entry}): {e}");
                }
            }
        }
    }

    /// An unfinished ext4 journal is only replayed when somebody asks for it: at the start nobody can tell whether
    /// the Linux that left it is hibernated somewhere DerpOS cannot look (encrypted swap).
    fn replay_pending(&mut self, name: &str) -> bool {
        self.find_volume(name).is_ok_and(|at| crate::ext4::needs_recovery(&self.volumes[at]))
    }

    pub(super) fn mount(&mut self, args: &str) -> Result<()> {
        let (name, point, flag) = super::mounttab::split_args(args);
        if name.is_empty() && flag.is_empty() {
            self.list_mounted();
            return Ok(());
        }
        if name.is_empty() || !matches!(flag.as_str(), "" | "-w") {
            println!("usage: mount <volume from lsblk: id, alias or name> [<path>] [-w]");
            crate::script::fail();
            return Ok(());
        }
        match point {
            Some(path) => self.mount_at(&name, &path, flag == "-w"),
            None => self.mount_named(&name, flag == "-w"),
        }
    }

    fn mount_named(&mut self, name: &str, writable: bool) -> Result<()> {
        let id = self.volume_id(name)?;
        let (mounted, gone) = self.keeping_points(&id, |files| files.mount_volume(&id, writable));
        for path in gone {
            println!("{path} is no mount point any more: {id} is not mounted");
        }
        match mounted {
            Ok(fs) => {
                let shown = self.display_name(&id);
                let named = if shown == id { String::new() } else { format!(", named {shown}") };
                println!("mounted {id} ({fs}) {}{named}", if writable { "read-write" } else { "read-only" });
                Ok(())
            }
            Err(e) => {
                if let Some(driver) = e.driver {
                    print!("{driver}: ");
                } else if let Some(what) = e.identified {
                    println!("{what}");
                }
                Err(e.reason)
            }
        }
    }

    pub(super) fn mkfs(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let volume = self.find_volume(name).ok().map(|at| self.volumes[at].clone());
        let (Some(volume), "" | "--force") = (volume, flag) else {
            println!("usage: mkfs <volume from lsblk> [--force]");
            crate::script::fail();
            return Ok(());
        };
        let name = format!("d{}p{}", volume.disk, volume.number);
        if self.find_volume(&name).ok().and_then(|at| self.idents().get(at)).is_some_and(|i| i.holds_system()) {
            println!("refusing: {name} holds the system (boot partition or DSystem); formatting it would lose it");
            crate::script::fail();
            return Ok(());
        }
        let force = flag == "--force";
        if self.mounted.is_some() {
            self.unmount()?;
            println!("unmounted the current volume");
        }
        // nobody may mount it while it is formatted (a mount on another console would be destroyed)
        let _exclusive = super::claims::exclusive(&name)?;
        let found = DRIVERS.iter().find(|(_, mount)| matches!(mount(&volume, false), Ok(Some(_)))).map(|d| d.0);
        println!(
            "{name}: {} MiB, partition type {}, {}{}",
            volume.sectors / 2048,
            volume.kind,
            if found.is_some() { "contains " } else { "no filesystem recognized" },
            found.unwrap_or("")
        );
        // Only a partition typed DerpFS that holds no filesystem may be
        // formatted without --force.
        if !force && (volume.kind != "DerpFS" || found.is_some()) {
            println!("refusing: this would destroy all data on {name}. Use: mkfs {name} --force");
            return Ok(());
        }
        println!("erasing {name} and creating DerpFS...");
        derpfs::format(&volume)?;
        println!("done. mount {name} -w");
        Ok(())
    }

    /// `fsck <volume>`: checks a whole DerpFS volume read-only (derpfs/check.rs). It must not be mounted anywhere,
    /// so that nothing changes it during the walk.
    pub(super) fn fsck(&mut self, mut args: &str) -> Result<()> {
        let name = word(&mut args);
        let Some(volume) = self.find_volume(name).ok().map(|at| self.volumes[at].clone()) else {
            println!("usage: fsck <DerpFS volume from lsblk>");
            crate::script::fail();
            return Ok(());
        };
        let id = format!("d{}p{}", volume.disk, volume.number);
        let _exclusive = super::claims::exclusive(&id)?;
        match derpfs::check(&volume) {
            Ok(Some(c)) => println!(
                "{id}: DerpFS clean, label {:?}, {} tree nodes, {} blocks in use, {} leaked",
                c.label, c.nodes, c.blocks, c.leaked
            ),
            Ok(None) => {
                println!("{id}: not DerpFS");
                crate::script::fail();
            }
            Err(e) => {
                println!("{id}: {e}");
                crate::script::fail();
            }
        }
        Ok(())
    }

    /// `lsblk`: every disk and its volumes with id, size, partition type and name; an alias names the label it
    /// hides, the boot partition is marked.
    pub(super) fn lsblk(&mut self) {
        let devices = block::devices();
        if devices.is_empty() {
            println!("no disks found (SATA, NVMe and USB are supported)");
        }
        let aliases = super::names::aliases();
        let idents = self.idents().to_vec();
        for (n, d) in devices.iter().enumerate() {
            if !d.present() {
                println!("d{n}  removed");
                continue;
            }
            if d.sector_count() == 0 {
                println!("d{n}  no medium");
                continue;
            }
            println!("d{n}  {} MiB", d.sector_count() * d.sector_size() as u64 >> 20);
            for (v, ident) in self.volumes.iter().zip(&idents).filter(|(v, _)| v.disk == n) {
                let mut name = Some(ident.display(&aliases)).filter(|n| *n != ident.id).unwrap_or_default();
                if ident.alias(&aliases).is_some() {
                    name += &format!(" (alias of {})", ident.base_name());
                }
                if ident.boot {
                    name += "  [started from here]";
                }
                if ident.system {
                    name += "  [system volume]";
                }
                let what = v.identify().map(|w| format!("  [{w}]")).unwrap_or_default();
                println!("  {}  {} MiB  {}  {name}{what}", ident.id, v.sectors / 2048, v.kind);
            }
        }
    }
}
