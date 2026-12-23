//! What `install --migrate` takes from the EFI system partition to DSystem: everything except the loader and what
//! only the firmware stage or a `readonly` build reads there. The FAT32 volume is hostile input: names, depth, count
//! and sizes are bounded.

use crate::block::Result;
use crate::fs::{FileSystem, Kind};
use crate::part::Volume;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Stay on the ESP: the loader, the stored screen size, the log of a readonly build, Windows' folder.
const STAYS: [&str; 4] = ["EFI", "derpos.res", "log.bin", "System Volume Information"];
/// DerpOS reads these by exactly this name, and DerpFS names are case-sensitive.
const SYSTEM: [&str; 7] =
    ["derpos.conf", "derpos.users", "autorun.txt", "boot.ds", "terminal.ds", "drivers", "scripts"];
const MAX_ITEMS: usize = 4096;
const MAX_DEPTH: usize = 8;
const MAX_FILE: u64 = 256 << 20;

pub(super) struct Item {
    from: String,
    to: String,
    folder: bool,
    pub size: u64,
}

/// Folders before what is in them.
pub(super) fn list(esp: &mut dyn FileSystem) -> Result<Vec<Item>> {
    let mut items: Vec<Item> = Vec::new();
    let mut folders = alloc::vec![(String::new(), String::new(), 0usize)];
    while let Some((from, to, depth)) = folders.pop() {
        for e in esp.list(if from.is_empty() { "/" } else { &from })? {
            let name = e.name.as_str();
            if matches!(name, "" | "." | "..") || name.contains('/') {
                continue;
            }
            if depth == 0 && STAYS.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                continue;
            }
            let known = SYSTEM.iter().find(|s| depth == 0 && s.eq_ignore_ascii_case(name));
            let new = match known {
                Some(known) => String::from(*known),
                None if to == "/drivers" => name.to_ascii_lowercase(),
                None => String::from(name),
            };
            let folder = matches!(e.kind, Kind::Directory);
            let size = if folder { 0 } else { e.size };
            if items.len() >= MAX_ITEMS || size > MAX_FILE || depth >= MAX_DEPTH {
                return Err("the boot partition holds too many, too large or too deeply nested files");
            }
            let item = Item { from: format!("{from}/{name}"), to: format!("{to}/{new}"), folder, size };
            if folder {
                folders.push((item.from.clone(), item.to.clone(), depth + 1));
            }
            items.try_reserve(1).map_err(|_| "out of memory")?;
            items.push(item);
        }
    }
    Ok(items)
}

pub(super) fn copy(esp: &mut dyn FileSystem, system: &mut dyn FileSystem, items: &[Item]) -> Result<()> {
    for item in items {
        if item.folder {
            system.mkdir(&item.to)?;
        } else {
            system.write_file(&item.to, &esp.read_file(&item.from)?)?;
        }
    }
    Ok(())
}

pub(super) fn verify(esp: &mut dyn FileSystem, system: &mut dyn FileSystem, items: &[Item]) -> Result<()> {
    for item in items.iter().filter(|i| !i.folder) {
        if esp.read_file(&item.from)? != system.read_file(&item.to)? {
            return Err("a copied file does not read back as the original");
        }
    }
    Ok(())
}

/// Settings and accounts leave the ESP (overwritten in place, then removed): a stale password hash must not stay on
/// a partition that everything can read. All other files stay as a copy.
pub(super) fn remove_originals(boot: &Volume) -> bool {
    let Ok(Some(mut esp)) = crate::fat32::mount(boot, true) else { return false };
    let files = [crate::session::store::FILE_NAME, crate::settings::store::FILE_NAME];
    files.iter().fold(true, |ok, name| crate::session::persist::scrub_in(esp.as_mut(), name) && ok)
}
