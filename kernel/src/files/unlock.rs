//! `unlock <volume> [-w]`: asks for the passphrase (LUKS) or the password or recovery password (BitLocker) and puts
//! the decrypted view in the volume's place in the list, so that `mount` works on it (`-w` mounts it read-write at
//! once). `lock [<volume>]` (and logging out) forgets the keys again. The desktop's explorer goes through the same
//! `unlock_volume` and `lock_volume`.

use super::Files;
use crate::session::{self, prompt, secret::Secret};
use crate::{bitlocker, luks, part, println, script};
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};

/// What the list calls a decrypted view (`sync_volumes` keeps these across rescans).
pub const UNLOCKED: &str = "unlocked LUKS";
pub const UNLOCKED_BITLOCKER: &str = "unlocked BitLocker";

/// Is this volume kind a decrypted view (LUKS or BitLocker)?
pub fn is_unlocked(kind: &str) -> bool {
    kind == UNLOCKED || kind == UNLOCKED_BITLOCKER
}

/// Counts unlocks and locks, so that a list of the volumes (the explorer's places) knows it is out of date.
static CHANGES: AtomicU32 = AtomicU32::new(0);

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// Changes when a disk comes or goes (`block::generation`) and when a volume is unlocked or locked.
pub fn volumes_generation() -> u32 {
    crate::block::generation() ^ CHANGES.load(Ordering::Relaxed).rotate_left(16)
}

impl Files {
    fn volume_index(&mut self, name: &str) -> Option<usize> {
        self.find_volume(name).ok()
    }

    /// Unlocks `name` with `passphrase`: the one path of the shell and the desktop. The real passphrase is tried
    /// first; only a refused one is checked as a duress credential, which wipes (`session::duress`).
    /// The answer is a line about the volume (BitLocker: method and protector), empty for LUKS.
    pub fn unlock_volume(&mut self, name: &str, passphrase: &Secret) -> crate::block::Result<String> {
        if session::require(session::Right::Mount).is_err() {
            return Err("log in before unlocking a volume");
        }
        let at = self.volume_index(name).ok_or("no such volume")?;
        let volume = self.volumes[at].clone();
        if is_unlocked(volume.kind) {
            return Err("this volume is unlocked already");
        }
        let mut first = [0u8; 512];
        volume.read(0, &mut first)?;
        let opened = if bitlocker::is_bitlocker(&first) {
            bitlocker::unlock(&volume, passphrase.as_bytes()).map(|(d, about)| (d, about, UNLOCKED_BITLOCKER))
        } else {
            luks::unlock(&volume, passphrase.as_bytes()).map(|d| (d, String::new(), UNLOCKED))
        };
        match opened {
            Ok((device, about, kind)) => {
                self.volumes[at] = volume.viewed_through(device, kind);
                changed();
                Ok(about)
            }
            Err(e) => {
                if session::duress::check(passphrase.as_bytes()) {
                    session::duress::finish(self);
                }
                Err(e)
            }
        }
    }

    pub(super) fn unlock(&mut self, mut args: &str) -> crate::block::Result<()> {
        let (name, flag) = (super::word(&mut args), super::word(&mut args));
        let (Some(_), "" | "-w") = (self.volume_index(name), flag) else {
            println!("usage: unlock <volume from lsblk> [-w]");
            script::fail();
            return Ok(());
        };
        if prompt::unavailable() {
            return Err("passphrases cannot be typed in a desktop terminal: use the text console (Ctrl+Alt+Q)");
        }
        let Some(passphrase) = prompt::read("Passphrase: ", self) else { return Ok(()) };
        let result = self.unlock_volume(name, &passphrase);
        drop(passphrase);
        let about = result?;
        if !about.is_empty() {
            // the serial of the file system inside shows that its boot sector decrypted right
            let serial = self.volume_index(name).and_then(|at| super::label::probe(&self.volumes[at]).serial);
            println!("{about}; file system serial {}", serial.as_deref().unwrap_or("none"));
        }
        if flag == "-w" {
            println!("unlocked {name}");
            return self.mount(&format!("\"{name}\" -w"));
        }
        println!("unlocked {name}. mount {name} (read-only) or mount {name} -w (read-write)");
        Ok(())
    }

    /// `lock` forgets every unlocked volume, `lock <volume>` only that one.
    pub(super) fn lock_command(&mut self, mut args: &str) -> crate::block::Result<()> {
        match super::word(&mut args) {
            "" => self.lock(),
            name => {
                self.lock_volume(name)?;
                println!("locked {name}");
                Ok(())
            }
        }
    }

    /// Forgets the key of one unlocked volume; it is unmounted first (writing back) if it is the mounted one.
    pub fn lock_volume(&mut self, name: &str) -> crate::block::Result<()> {
        let at = self.volume_index(name).ok_or("no such volume")?;
        if !is_unlocked(self.volumes[at].kind) {
            return Err("this volume is not unlocked");
        }
        let id = format!("d{}p{}", self.volumes[at].disk, self.volumes[at].number);
        if self.is_mounted(&id) {
            self.unmount_volume(&id)?;
        }
        let (disk, number) = (self.volumes[at].disk, self.volumes[at].number);
        let fresh = part::scan().into_iter().find(|v| v.disk == disk && v.number == number);
        match fresh {
            Some(v) => self.volumes[at] = v,
            None => {
                self.volumes.remove(at);
            }
        }
        changed();
        Ok(())
    }

    /// Forgets all unlocked volumes (and unmounts first).
    pub fn lock(&mut self) -> crate::block::Result<()> {
        self.unmount()?;
        self.volumes = part::scan();
        changed();
        Ok(())
    }

    /// The duress wipe: lets the mounted volume go and forgets every unlocked volume even if writing back fails,
    /// so that no LUKS key stays in memory (the decrypting devices zero their keys when they are dropped).
    pub fn forget_all(&mut self) {
        let _ = self.unmount();
        self.volumes = part::scan();
        changed();
        self.blocks = crate::block::generation();
    }
}
