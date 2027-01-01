//! Mounting a disk with the driver under test and reading everything on it.

use crate::disk::Disk;
use crate::fs::{FileSystem, Kind};
use crate::part::Volume;
use crate::watch::{FILE_SYSTEM, FILE_SYSTEMS};
use std::collections::BTreeMap;

pub type Mount = fn(&Volume, bool) -> crate::block::Result<Option<Box<dyn FileSystem>>>;

pub fn driver(name: &str) -> Mount {
    if let Some(index) = FILE_SYSTEMS.iter().position(|&fs| fs == name) {
        FILE_SYSTEM.store(index, std::sync::atomic::Ordering::Relaxed);
    }
    match name {
        "btrfs" => crate::btrfs::mount,
        "xfs" => crate::xfs::mount,
        "hfsplus" => crate::hfsplus::mount,
        "apfs" => crate::apfs::mount,
        _ => panic!("unknown file system {name}"),
    }
}

/// Every path with what is there: a folder, or a file's length and a hash of its content.
pub type Tree = BTreeMap<String, String>;

const MAX_ENTRIES: usize = 4000;

pub fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3))
}

/// Errors are entries of their own, so a tree that cannot be read is never equal to a sound one.
pub fn tree(fs: &mut dyn FileSystem) -> Tree {
    let mut out = Tree::new();
    let mut folders = vec![(String::new(), 0u32)];
    while let Some((folder, depth)) = folders.pop() {
        let entries = match fs.list(if folder.is_empty() { "/" } else { &folder }) {
            Ok(entries) => entries,
            Err(e) => {
                out.insert(format!("{folder}/"), format!("error: {e}"));
                continue;
            }
        };
        for entry in entries {
            if out.len() >= MAX_ENTRIES {
                return out;
            }
            let path = format!("{folder}/{}", entry.name);
            // a journaled HFS+ volume: these change with every transaction
            if path == "/.journal" || path == "/.journal_info_block" {
                continue;
            }
            let what = match entry.kind {
                Kind::Directory => {
                    if depth < 16 {
                        folders.push((path.clone(), depth + 1));
                    }
                    "folder".into()
                }
                Kind::Symlink(target) => format!("link to {target}"),
                Kind::File => match fs.read_file(&path) {
                    Ok(data) => {
                        if fs.ranges() {
                            let mut piece = [0; 700];
                            let at = (data.len() as u64 / 2).saturating_sub(100);
                            let _ = fs.read_at(&path, at, &mut piece);
                        }
                        format!("{} bytes, {:016x}", data.len(), hash(&data))
                    }
                    // a device, a pipe or a socket has no content
                    Err("not a regular file") => "special file".to_string(),
                    Err(e) => format!("error: {e}"),
                },
            };
            out.insert(path, what);
        }
    }
    out
}

/// The tree as a read-only mount of a copy of `disk` sees it.
pub fn read(mount: Mount, disk: &Disk) -> Result<Tree, &'static str> {
    let volume = Volume::new(disk.clone());
    let mut fs = mount(&volume, false)?.ok_or("not recognized")?;
    Ok(tree(&mut *fs))
}

/// One line per entry, as `fshost walk` prints it.
pub fn text(tree: &Tree) -> String {
    tree.iter().map(|(path, what)| format!("{path}: {what}\n")).collect()
}

/// Does anything in the tree end in an error?
pub fn has_errors(tree: &Tree) -> bool {
    tree.values().any(|what| what.starts_with("error: "))
}
