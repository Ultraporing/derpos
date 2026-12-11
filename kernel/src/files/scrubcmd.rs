//! `scrub <volume>` (#70): erases the free space of a DerpFS volume with zeros. DerpFS is copy-on-write, so the old
//! bytes of a rewritten or removed file stay in the blocks it freed until a later write reuses them; after a scrub
//! nothing of them is left on the volume (on an SSD the drive itself may still keep copies: docs/security.md).
//! Files in use are not touched. The volume must not be mounted (the scrub mounts it read-write by itself).

use super::{Files, word};
use crate::block::Result;
use crate::{derpfs, println};
use alloc::format;

/// Blocks looked at per step (128 MiB): the progress line comes at least this often.
const STEP: u64 = 1 << 15;

impl Files {
    pub(super) fn scrub(&mut self, mut args: &str) -> Result<()> {
        let name = word(&mut args);
        let found = if name.is_empty() { None } else { self.find_volume(name).ok() };
        let Some(volume) = found.map(|at| self.volumes[at].clone()) else {
            println!("usage: scrub <DerpFS volume from lsblk>  (erases its free space)");
            crate::script::fail();
            return Ok(());
        };
        let id = format!("d{}p{}", volume.disk, volume.number);
        if super::volume_in_use(&id) {
            return Err("mounted: unmount it first (on every console)");
        }
        // the system volume: nobody else may write its files meanwhile
        let _turn = match crate::settings::system::is_system(&volume) {
            true => Some(crate::settings::boot::writing()?),
            false => None,
        };
        let Some(mut fs) = derpfs::mount(&volume, true)? else {
            println!("{id}: not DerpFS (only DerpFS can erase its free space)");
            crate::script::fail();
            return Ok(());
        };
        let (mut at, mut shown) = (0, 0);
        loop {
            let (next, end) = fs.scrub_free(at, STEP)?;
            let percent = if end == 0 { 100 } else { next.min(end) * 100 / end };
            if next >= end {
                break;
            }
            if percent >= shown + 10 {
                println!("scrub {id}: {percent}%");
                shown = percent;
            }
            at = next;
        }
        fs.sync()?;
        println!("scrub {id}: free space erased");
        Ok(())
    }
}
