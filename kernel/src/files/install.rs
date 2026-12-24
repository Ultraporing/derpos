//! `install --migrate` (#71, docs/install.md): moves an install that keeps everything on the EFI system partition to
//! the DSystem layout, on the disk the system was started from. Without `--yes` only the plan is printed.
//!
//! The order makes every interruption harmless: the partition is added (or an empty one taken over) under a name the
//! kernel does not take for the system volume, formatted, filled and checked; only then does it get the label and the
//! name `DSystem`. Until then the old layout stays in use, and running the command again picks the partition up.
//! Settings and accounts leave the ESP last; a run with DSystem in use finishes that. Other partitions are never
//! written.

use super::install_copy;
use super::{DRIVERS, Files, claims, word};
use crate::block::{self, BlockDevice, Result};
use crate::part::{self, Volume, gpt};
use crate::settings::system::{self, State};
use crate::{derpfs, println};
use alloc::sync::Arc;

/// The name of a partition that is being filled.
const UNFINISHED: &str = "DerpOS new";
const NAME: &str = super::names::SYSTEM_NAME;
const MIN_BYTES: u64 = 8 << 20;

/// The partition to use: entry index, what it will be, and whether it exists already.
struct Target {
    index: usize,
    entry: gpt::Entry,
    exists: bool,
}

impl Files {
    pub(super) fn install(&mut self, mut args: &str) -> Result<()> {
        let (mut migrate, mut yes, mut named) = (false, false, "");
        loop {
            match word(&mut args) {
                "" => break,
                "--migrate" => migrate = true,
                "--yes" => yes = true,
                name if named.is_empty() && !name.starts_with('-') => named = name,
                _ => migrate = false,
            }
        }
        if !migrate {
            println!("usage: install --migrate [<empty partition from lsblk>] [--yes]");
            crate::script::fail();
            return Ok(());
        }
        let boot = crate::settings::boot::boot_partition().ok_or("the partition DerpOS started from is unknown")?;
        match system::state() {
            State::Absent => {}
            State::Ready(..) => return self.finish_removal(&boot, yes),
            State::Damaged(..) => return Err(system::DAMAGED),
        }
        let chosen = match named {
            "" => None,
            name => {
                let at = self.find_volume(name)?;
                Some(self.volumes[at].clone())
            }
        };
        if self.mounted.is_some() {
            self.unmount()?;
            println!("unmounted the current volume");
        }
        // no console mounts anything of this disk and nobody saves a system file while its table changes
        let _disk = claims::exclusive_disk(boot.disk)?;
        let turn = crate::settings::boot::writing()?;
        let device = block::devices().get(boot.disk).cloned().ok_or("the disk is gone")?;
        let device = block::guard(device);
        let mut table = gpt::Table::load(device.as_ref())?;
        let mut esp = crate::fat32::mount(&boot, false)?.ok_or("the boot partition is not FAT32")?;
        let items = install_copy::list(esp.as_mut())?;
        let bytes: u64 = items.iter().map(|i| i.size).sum();
        let need = MIN_BYTES.max(bytes + bytes / 8 + (4 << 20));
        let target = choose(&table, device.as_ref(), &boot, chosen.as_ref(), need)?;
        let size = device.sector_size() as u64;
        let mib = (target.entry.last - target.entry.first + 1) * size >> 20;
        let how = if target.exists { "partition" } else { "new partition in unused space," };
        println!("install: {how} d{}p{}, {mib} MiB, becomes {NAME} (DerpFS)", boot.disk, target.index + 1);
        println!("install: {} files and folders ({bytes} bytes) are copied from the boot partition", items.len());
        if let Some(what) = table.damaged {
            println!("install: {what}; both tables are written anew");
        }
        if target.exists {
            println!("install: d{}p{} is FORMATTED, everything on it is lost", boot.disk, target.index + 1);
        }
        if !yes {
            println!("install: nothing was changed. Run it again with --yes");
            return Ok(());
        }
        let volume = prepare(&mut table, device.clone(), &boot, &target)?;
        derpfs::format(&volume)?;
        let mut fs = derpfs::mount(&volume, true)?.ok_or("the new volume does not mount")?;
        install_copy::copy(esp.as_mut(), fs.as_mut(), &items)?;
        fs.sync()?;
        drop(fs);
        derpfs::check(&volume)?.ok_or("the new volume does not check")?;
        let mut fs = derpfs::mount(&volume, false)?.ok_or("the new volume does not mount")?;
        install_copy::verify(esp.as_mut(), fs.as_mut(), &items)?;
        drop((fs, esp));
        // from here on the volume is DSystem (label and name each suffice)
        let named = derpfs::set_label(&volume, NAME).and_then(|()| {
            let mut entry = target.entry;
            entry.set_name(NAME);
            table.set(target.index, &entry)?;
            table.commit(device.as_ref())
        });
        // also after a failure: whatever the disk says now decides where the next save goes
        block::changed();
        let adopted = system::adopt();
        named?;
        if !adopted {
            return Err("the new system volume is not accepted (see settings path); the boot partition is unchanged");
        }
        println!("install: done, settings, accounts, drivers and scripts are on {NAME} now");
        remove_originals(&boot);
        drop(turn);
        self.sync_volumes();
        Ok(())
    }

    /// DSystem is in use: what an interrupted run left of settings and accounts on the boot partition is removed.
    fn finish_removal(&mut self, boot: &Volume, yes: bool) -> Result<()> {
        if !install_copy::has_originals(boot)? {
            return Err("this disk has a system volume DSystem already");
        }
        println!("install: {NAME} is in use; the boot partition still holds derpos.conf/derpos.users (unused)");
        if !yes {
            println!("install: they would be removed. Nothing was changed. Run it again with --yes");
            return Ok(());
        }
        if self.mounted.is_some() {
            self.unmount()?;
            println!("unmounted the current volume");
        }
        let _disk = claims::exclusive_disk(boot.disk)?;
        let _turn = crate::settings::boot::writing()?;
        remove_originals(boot);
        self.sync_volumes();
        Ok(())
    }
}

fn remove_originals(boot: &Volume) {
    if install_copy::remove_originals(boot) {
        println!("install: derpos.conf/derpos.users are gone from the boot partition");
    } else {
        println!("install: the old derpos.conf/derpos.users on the boot partition could not be removed (unused)");
    }
}

fn leftover(e: &gpt::Entry) -> bool {
    e.kind == gpt::DERPFS && e.named(UNFINISHED)
}

/// Nothing that DerpOS knows is on it, and what is looked at holds only zeros: all of a partition up to 1 GiB; of a
/// larger one the first 64 MiB, the last 16 MiB and 64 KiB every 64 MiB (at most 4096 such samples).
fn empty(v: &Volume) -> Result<bool> {
    if v.identify().is_some() || DRIVERS.iter().any(|(_, mount)| !matches!(mount(v, false), Ok(None))) {
        return Ok(false);
    }
    let mut buffer = alloc::vec![0u8; 64 * 1024];
    let chunk = (buffer.len() / 512) as u64;
    let mib = |n: u64| n * 2048;
    let (head, tail) = if v.sectors <= mib(1024) { (v.sectors, 0) } else { (mib(64), mib(16)) };
    let stride = mib(64).max(v.sectors / 4096).next_multiple_of(chunk);
    let mut at = 0;
    while at < v.sectors {
        let n = chunk.min(v.sectors - at);
        let part = &mut buffer[..n as usize * 512];
        v.read(at, part)?;
        if part.iter().any(|&b| b != 0) {
            return Ok(false);
        }
        at += n;
        if at >= head && at < v.sectors - tail {
            at = at.next_multiple_of(stride).min(v.sectors - tail);
        }
    }
    Ok(true)
}

fn choose(
    table: &gpt::Table,
    device: &dyn BlockDevice,
    boot: &Volume,
    chosen: Option<&Volume>,
    need: u64,
) -> Result<Target> {
    let size = device.sector_size() as u64;
    let align = (1 << 20) / size;
    let enough = |first: u64, last: u64| (last - first + 1).saturating_mul(size) >= need;
    let used = |index: usize| table.entry(index).map(|entry| (index, entry));
    let existing = match chosen {
        Some(v) => {
            if v.disk != boot.disk || v.number == boot.number {
                return Err("only another partition of the disk DerpOS started from can become DSystem");
            }
            let (index, entry) = v.number.checked_sub(1).and_then(used).ok_or("no such partition")?;
            if ![gpt::DERPFS, gpt::LINUX, gpt::BASIC_DATA].contains(&entry.kind) || entry.attributes != 0 {
                return Err("this partition has a type or attributes that are not touched");
            }
            if !leftover(&entry) && !empty(v)? {
                return Err("this partition is not empty, nothing is changed");
            }
            Some((index, entry))
        }
        None => (0..table.count()).filter_map(used).find(|(_, e)| leftover(e) && enough(e.first, e.last)),
    };
    if let Some((index, mut entry)) = existing {
        // grows into the unused space behind it
        entry.kind = gpt::DERPFS;
        entry.last = table.room_after(index).unwrap_or(entry.last).max(entry.last);
        if !enough(entry.first, entry.last) {
            return Err("this partition is too small");
        }
        return Ok(Target { index, entry, exists: true });
    }
    let index = (0..table.count()).find(|&i| table.entry(i).is_none()).ok_or("the partition table is full")?;
    let (first, last) = table
        .largest_gap(align)
        .filter(|&(a, b)| enough(a, b))
        .ok_or("not enough unused space on the disk: name an empty partition (install --migrate <volume>)")?;
    let mut unique = [0u8; 16];
    crate::rng::fill(&mut unique);
    unique[7] = unique[7] & 0x0F | 0x40;
    unique[8] = unique[8] & 0x3F | 0x80;
    let entry = gpt::Entry { kind: gpt::DERPFS, unique, first, last, attributes: 0, name: [0; 36] };
    Ok(Target { index, entry, exists: false })
}

/// Puts the partition into the table under the unfinished name and finds it as a volume.
fn prepare(table: &mut gpt::Table, device: Arc<dyn BlockDevice>, boot: &Volume, target: &Target) -> Result<Volume> {
    let mut entry = target.entry;
    entry.set_name(UNFINISHED);
    table.set(target.index, &entry)?;
    table.commit(device.as_ref())?;
    block::changed();
    let ratio = (device.sector_size() / 512) as u64;
    part::scan()
        .into_iter()
        .find(|v| {
            v.disk == boot.disk
                && v.number == target.index + 1
                && v.start() == entry.first * ratio
                && v.sectors == (entry.last - entry.first + 1) * ratio
        })
        .ok_or("the new partition is not found")
}
