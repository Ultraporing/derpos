//! The firmware on the disk: `/firmware/<path>` of the volume that also holds the settings, the licence files next to
//! it (`/firmware/LICENSES/`), and per accepted group `/firmware/<group>.accepted`. The volume can be written by
//! others, so every file is checked against the manifest again before it is used.

use super::{Group, Item, manifest};
use crate::crypto::hash::Hash;
use crate::fs::FileSystem;
use crate::settings::boot::{boot_volume, writing};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const DIR: &str = "/firmware";
/// Bytes that stay free on the volume, for settings, accounts and drivers.
const RESERVE: u64 = 8 << 20;

pub fn path(relative: &str) -> String {
    format!("{DIR}/{relative}")
}

/// Is `data` the file the manifest describes?
pub fn is(item: &Item, data: &[u8]) -> bool {
    data.len() == item.size
        && Hash::Sha256.digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>() == item.sha
}

fn open() -> Option<Box<dyn FileSystem>> {
    boot_volume(false).ok().map(|v| v.0)
}

/// Reads a stored file if it is what the manifest says. A file of another size is not even read.
fn verified(fs: &mut dyn FileSystem, item: &Item) -> Option<Vec<u8>> {
    let at = path(item.path);
    if fs.stat(&at).ok()?.size != item.size as u64 {
        return None;
    }
    fs.read_file(&at).ok().filter(|data| is(item, data))
}

pub fn installed(item: &Item) -> Option<Vec<u8>> {
    verified(open()?.as_mut(), item)
}

/// What the user accepted: the release and the licence texts. A change of either asks again.
fn record(group: &Group) -> String {
    let mut text = format!("derpos-firmware-accepted 1\ngroup {}\nrelease {}\n", group.name, group.release);
    for licence in &group.licences {
        text += &format!("licence {} {}\n", licence.path, licence.sha);
    }
    text
}

fn record_path(group: &Group) -> String {
    format!("{DIR}/{}.accepted", group.name)
}

fn accepted_on(fs: &mut dyn FileSystem, group: &Group) -> bool {
    let at = record_path(group);
    fs.stat(&at).is_ok_and(|e| e.size < 4096)
        && fs.read_file(&at).is_ok_and(|data| data.starts_with(record(group).as_bytes()))
}

pub fn accept(group: &Group) -> Result<(), &'static str> {
    let text = format!("{}time {}\n", record(group), crate::clock::unix_time());
    write(&record_path(group), text.as_bytes())
}

/// Writes one file below `/firmware`, making its folders.
pub fn write(at: &str, data: &[u8]) -> Result<(), &'static str> {
    let _turn = writing()?;
    let (mut fs, _) = boot_volume(true)?;
    for (end, _) in at.match_indices('/').skip(1) {
        if fs.stat(&at[..end]).is_err() {
            fs.mkdir(&at[..end])?;
        }
    }
    fs.write_file(at, data)?;
    fs.sync()
}

/// Can the volume be written? Asked before anything is downloaded.
pub fn writable() -> Result<&'static str, &'static str> {
    let _turn = writing()?;
    boot_volume(true).map(|v| v.1)
}

/// (bytes needed with the reserve, bytes free) if the volume has too little room for what of the group is missing.
/// None: there is room, or the volume cannot tell.
pub fn missing_room(group: &Group) -> Option<(u64, u64)> {
    let mut fs = open()?;
    let space = fs.space()?;
    let block = space.block.max(1);
    let mut need = RESERVE;
    for item in group.files.iter().chain(&group.licences) {
        if !fs.stat(&path(item.path)).is_ok_and(|e| e.size == item.size as u64) {
            need += (item.size as u64).div_ceil(block) * block;
        }
    }
    let free = space.free.saturating_mul(block);
    (free < need).then_some((need, free))
}

/// How many of the group's files are there (by size), and whether the licence was accepted. None: no volume.
pub fn state(groups: &[Group]) -> Option<Vec<(usize, bool)>> {
    let mut fs = open()?;
    Some(
        groups
            .iter()
            .map(|g| {
                let there = |f: &&Item| fs.stat(&path(f.path)).is_ok_and(|e| e.size == f.size as u64);
                let count = g.files.iter().filter(there).count();
                (count, accepted_on(fs.as_mut(), g))
            })
            .collect(),
    )
}

/// Removes a group: first the acceptance (from then on nothing of it is used), then its files, the licence files no
/// other accepted group names, and the folders that became empty. Returns how many firmware files were removed.
pub fn remove(group: &Group) -> Result<usize, &'static str> {
    let _turn = writing()?;
    let (mut fs, _) = boot_volume(true)?;
    let record = record_path(group);
    if fs.stat(&record).is_ok() {
        fs.remove(&record)?;
    }
    let others: Vec<Group> =
        manifest::groups().into_iter().filter(|g| g.name != group.name && accepted_on(fs.as_mut(), g)).collect();
    let shared = |at: &str| others.iter().any(|g| g.licences.iter().any(|l| l.path == at));
    let mut count = 0;
    let mut folders: Vec<String> = Vec::new();
    let licences = group.licences.iter().filter(|l| !shared(l.path));
    for (item, firmware) in group.files.iter().map(|f| (f, true)).chain(licences.map(|l| (l, false))) {
        let at = path(item.path);
        if fs.stat(&at).is_err() {
            continue;
        }
        fs.remove(&at)?;
        count += firmware as usize;
        for (end, _) in at.match_indices('/').skip(1) {
            folders.push(at[..end].into());
        }
    }
    folders.push(DIR.into());
    folders.sort_by_key(|f| core::cmp::Reverse(f.len()));
    folders.dedup();
    for folder in &folders {
        let _ = fs.remove(folder); // refused while something is in it
    }
    fs.sync()?;
    Ok(count)
}

/// Is there a file of this name of an accepted group, of the right size? (`load` checks what is in it.)
pub fn present(name: &str) -> bool {
    let groups = manifest::groups();
    let Some(mut fs) = open() else { return false };
    groups.iter().any(|g| {
        g.file(name).is_some_and(|item| {
            accepted_on(fs.as_mut(), g) && fs.stat(&path(item.path)).is_ok_and(|e| e.size == item.size as u64)
        })
    })
}

/// The file a driver asks for by `name`: of an accepted group, installed and unchanged.
pub fn load(name: &str) -> Option<Vec<u8>> {
    let groups = manifest::groups();
    let mut fs = open()?;
    groups.iter().find_map(|g| {
        let item = g.file(name)?;
        accepted_on(fs.as_mut(), g).then(|| verified(fs.as_mut(), item)).flatten()
    })
}

pub fn selftest() -> bool {
    let empty = Item { path: "a", size: 3, sha: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" };
    is(&empty, b"abc") && !is(&empty, b"abd") && !is(&empty, b"abcd") && !is(&empty, b"")
}
