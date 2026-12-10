//! Mounting by the shell: `mount`, `mkfs` and the mount of the setting `Storage.Mount` at the start.

use super::{DRIVERS, Files, word};
use crate::block::Result;
use crate::{derpfs, print, println};
use alloc::format;

impl Files {
    /// Mounts the volume of the setting `Storage.Mount`, if one is set and nothing is mounted. With a login this
    /// happens when somebody has logged in.
    pub fn mount_at_start(&mut self) {
        let target = crate::settings::get().mount;
        let allowed = crate::session::gate() == crate::session::Gate::Open || crate::session::logged_in().is_some();
        if !target.is_empty() && allowed && self.mounted.is_none() {
            if let Err(e) = self.mount(&target) {
                println!("mount at start ({target}): {e}");
            }
        }
    }

    pub(super) fn mount(&mut self, mut args: &str) -> Result<()> {
        let (name, flag) = (word(&mut args), word(&mut args));
        let known = self.volumes.iter().any(|v| format!("d{}p{}", v.disk, v.number) == name);
        let (true, "" | "-w") = (known, flag) else {
            println!("usage: mount <volume from lsblk> [-w]");
            crate::script::fail();
            return Ok(());
        };
        let writable = flag == "-w";
        match self.mount_volume(name, writable) {
            Ok(fs) => {
                println!("mounted {name} ({fs}) {}", if writable { "read-write" } else { "read-only" });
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
        let volume = self.volumes.iter().find(|v| format!("d{}p{}", v.disk, v.number) == name).cloned();
        let (Some(volume), "" | "--force") = (volume, flag) else {
            println!("usage: mkfs <volume from lsblk> [--force]");
            crate::script::fail();
            return Ok(());
        };
        let force = flag == "--force";
        if self.mounted.is_some() {
            self.unmount()?;
            println!("unmounted the current volume");
        }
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
}
