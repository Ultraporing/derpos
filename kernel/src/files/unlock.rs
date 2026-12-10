//! `unlock <volume>`: asks for the passphrase and puts the decrypted view in the volume's place in the list, so
//! that `mount` works on it. `lock` (and logging out) forgets the keys again.

use super::Files;
use crate::session::{self, prompt};
use crate::{luks, part, println, script};
use alloc::format;

impl Files {
    pub(super) fn unlock(&mut self, name: &str) -> crate::block::Result<()> {
        let found = self.volumes.iter().position(|v| format!("d{}p{}", v.disk, v.number) == name);
        let Some(at) = found else {
            println!("usage: unlock <volume from lsblk>");
            script::fail();
            return Ok(());
        };
        if prompt::unavailable() {
            return Err("passphrases cannot be typed in a desktop terminal: use the text console (Ctrl+Alt+Q)");
        }
        let Some(passphrase) = prompt::read("Passphrase: ", self) else { return Ok(()) };
        let volume = self.volumes[at].clone();
        let device = match luks::unlock(&volume, passphrase.as_bytes()) {
            Ok(device) => device,
            // the real passphrase is tried first; only a refused one can be a duress credential
            Err(e) => {
                if session::duress::check(passphrase.as_bytes()) {
                    drop(passphrase);
                    session::duress::finish(self);
                }
                return Err(e);
            }
        };
        self.volumes[at] = volume.viewed_through(device, "unlocked LUKS");
        println!("unlocked {name} (read-only). mount {name}");
        Ok(())
    }

    /// Forgets all unlocked volumes (and unmounts first).
    pub fn lock(&mut self) -> crate::block::Result<()> {
        self.unmount()?;
        self.volumes = part::scan();
        Ok(())
    }

    /// The duress wipe: lets the mounted volume go and forgets every unlocked volume even if writing back fails,
    /// so that no LUKS key stays in memory (the decrypting devices zero their keys when they are dropped).
    pub fn forget_all(&mut self) {
        let _ = self.unmount();
        self.volumes = part::scan();
        self.blocks = crate::block::generation();
    }
}
