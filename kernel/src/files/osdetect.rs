//! Finds installed operating systems on the volumes (`lsos`, issue #74). Detection only reads: every volume is opened
//! read-only for a few lookups and closed again. Foreign volumes are hostile input: names are cut and cleaned.

use super::Files;
use super::drivemap::{self, VolumeKey};
use super::fstab::{self, SpecKey};
use crate::fs::{FileSystem, Kind};
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest name kept from a foreign `os-release`.
const NAME_MAX: usize = 48;
/// An `os-release` is a few hundred bytes; anything bigger is not read.
const OS_RELEASE_MAX: usize = 16 * 1024;
/// A SYSTEM hive is some tens of MiB; a bigger one is not read (it is read whole).
const HIVE_MAX: u64 = 128 * 1024 * 1024;

/// What kind of system an installation is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Windows,
    Linux,
}

/// One installed system with the volumes that belong to it. The mapping is many-to-many: a data volume may be
/// listed by several systems (the part that reads `MountedDevices` and `fstab` fills the other drives in later).
#[derive(Clone)]
pub struct System {
    /// "Windows", "Debian GNU/Linux 12 (bookworm)", numbered ("Windows #2") when the name occurs twice.
    pub name: String,
    pub family: Family,
    /// The volume ids (`d1p2`) of this system; the first one holds the system itself.
    pub drives: Vec<String>,
    /// Windows: the drive letters of this installation and the volume each one is on (`MountedDevices`).
    pub letters: Vec<(char, String)>,
    /// Windows: the user folders (profiles) under `\Users`, at most 16; `installs.rs` picks one for a program.
    pub profiles: Vec<String>,
    /// Linux: the mount points of its `/etc/fstab` and the volume each one is on.
    pub mounts: Vec<(String, String)>,
}

fn is_dir(entries: &[crate::fs::DirEntry], name: &str) -> bool {
    entries.iter().any(|e| e.name.eq_ignore_ascii_case(name) && matches!(e.kind, Kind::Directory))
}

fn has_file(entries: &[crate::fs::DirEntry], name: &str) -> bool {
    entries.iter().any(|e| e.name.eq_ignore_ascii_case(name) && !matches!(e.kind, Kind::Directory))
}

/// Windows: `\Windows\System32\config\SYSTEM` and `ntoskrnl.exe`, both found by listing (never by reading them).
/// The size of `ntoskrnl.exe` if this is a Windows.
fn windows_kernel(fs: &mut dyn FileSystem) -> Option<u64> {
    let root = fs.list("/").unwrap_or_default();
    if !is_dir(&root, "Windows") {
        return None;
    }
    let system32 = fs.list("/Windows/System32").unwrap_or_default();
    let kernel =
        system32.iter().find(|e| e.name.eq_ignore_ascii_case("ntoskrnl.exe") && !matches!(e.kind, Kind::Directory))?;
    if !is_dir(&system32, "config") {
        return None;
    }
    has_file(&fs.list("/Windows/System32/config").unwrap_or_default(), "SYSTEM").then_some(kernel.size)
}

/// The drive letters from the installation's own `MountedDevices` (the SYSTEM hive is untrusted input).
fn windows_letters(fs: &mut dyn FileSystem, keys: &[VolumeKey]) -> Vec<(char, String)> {
    let Ok(config) = fs.list("/Windows/System32/config") else { return Vec::new() };
    let Some(hive) = config.iter().find(|e| e.name.eq_ignore_ascii_case("SYSTEM") && e.size <= HIVE_MAX) else {
        return Vec::new();
    };
    let Ok(data) = fs.read_file(&format!("/Windows/System32/config/{}", hive.name)) else { return Vec::new() };
    let Some(hive) = crate::registry::Hive::new(&data) else { return Vec::new() };
    let Some(key) = hive.find("MountedDevices") else { return Vec::new() };
    let entries: Vec<(String, Vec<u8>)> = hive.values(key).into_iter().map(|v| (v.name, v.data)).collect();
    drivemap::letters(&entries, keys)
}

/// The user folders under `\Users`: not `Public`, `Default`, `All Users`; plain printable ASCII, short, at most 16.
fn windows_profiles(fs: &mut dyn FileSystem) -> Vec<String> {
    const SKIP: [&str; 7] = [".", "..", "Public", "Default", "Default User", "All Users", "Default.migrated"];
    let Ok(users) = fs.list("/Users") else { return Vec::new() };
    let clean = |name: &str| {
        name.len() <= 64 && name.bytes().all(|b| (b' '..=b'~').contains(&b) && !b"\\/:*?\"<>|%".contains(&b))
    };
    users
        .iter()
        .filter(|e| matches!(e.kind, Kind::Directory) && !SKIP.iter().any(|s| e.name.eq_ignore_ascii_case(s)))
        .filter(|e| clean(&e.name))
        .take(16)
        .map(|e| e.name.clone())
        .collect()
}

/// The mounts of a Linux from its `/etc/fstab` (bounded, untrusted).
fn linux_mounts(fs: &mut dyn FileSystem, keys: &[SpecKey]) -> Vec<(String, String)> {
    let Ok(etc) = fs.list("/etc") else { return Vec::new() };
    let big = |e: &&crate::fs::DirEntry| {
        e.name == "fstab" && !matches!(e.kind, Kind::Directory) && e.size <= fstab::FSTAB_MAX as u64
    };
    if etc.iter().find(big).is_none() {
        return Vec::new();
    }
    let Ok(text) = fs.read_file("/etc/fstab") else { return Vec::new() };
    fstab::mounts(&String::from_utf8_lossy(&text[..text.len().min(fstab::FSTAB_MAX)]), keys)
}

/// Linux: the name from `/etc/os-release` (`PRETTY_NAME`, else `NAME`), plain printable ASCII and short. That is
/// often a link to `/usr/lib/os-release`, which is read then.
fn linux_name(fs: &mut dyn FileSystem) -> Option<String> {
    let mut found = None;
    for folder in ["/etc", "/usr/lib"] {
        let Ok(entries) = fs.list(folder) else { continue };
        let entry = entries.iter().find(|e| e.name == "os-release" && !matches!(e.kind, Kind::Directory));
        let Some(entry) = entry else { continue };
        if matches!(entry.kind, Kind::Symlink(_)) || entry.size > OS_RELEASE_MAX as u64 {
            continue;
        }
        found = Some(format!("{folder}/os-release"));
        break;
    }
    let text = fs.read_file(&found?).ok()?;
    let text = String::from_utf8_lossy(&text[..text.len().min(OS_RELEASE_MAX)]).into_owned();
    let value = |key: &str| {
        text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(|v| {
            let unquoted = v.trim().trim_matches(|c| c == '"' || c == '\'');
            let clean: String = unquoted.chars().filter(|c| (' '..='~').contains(c)).collect();
            clean.chars().take(NAME_MAX).collect::<String>()
        })
    };
    value("PRETTY_NAME").or_else(|| value("NAME")).filter(|n| !n.is_empty()).or_else(|| Some(String::from("Linux")))
}

/// Gives the second and later systems of the same name a number: "Windows", "Windows #2".
fn number_duplicates(systems: &mut [System]) {
    for at in 1..systems.len() {
        let base = systems[at].name.clone();
        let same = systems[..at].iter().filter(|s| s.name == base || s.name.starts_with(&format!("{base} #"))).count();
        if same > 0 {
            systems[at].name = format!("{base} #{}", same + 1);
        }
    }
}

impl Files {
    /// Every system found on the volumes, each with the volume it was found on.
    pub fn systems(&mut self) -> Vec<System> {
        self.sync_volumes();
        let ids: Vec<String> = self.idents().iter().map(|i| i.id.clone()).collect();
        let keys: Vec<VolumeKey> = self
            .volumes
            .iter()
            .zip(&ids)
            .map(|(v, id)| VolumeKey { id: id.clone(), unique: v.unique, start: v.start() })
            .collect();
        let specs: Vec<SpecKey> = self
            .idents()
            .iter()
            .map(|i| SpecKey {
                id: i.id.clone(),
                partuuid: i.guid.clone(),
                serial: i.serial.clone(),
                label: i.label.clone(),
            })
            .collect();
        let mut found = Vec::new();
        for id in ids {
            let Ok(mut fs) = self.open_read_only(&id) else { continue };
            if let Some(kernel) = windows_kernel(fs.as_mut()) {
                let letters = windows_letters(fs.as_mut(), &keys);
                // the volume the system lies on first, then the other drives it knows
                let mut drives = alloc::vec![id];
                for (_, volume) in &letters {
                    if !drives.contains(volume) {
                        drives.push(volume.clone());
                    }
                }
                found.push(System {
                    name: super::winver::windows_name(fs.as_mut(), kernel),
                    family: Family::Windows,
                    drives,
                    letters,
                    profiles: windows_profiles(fs.as_mut()),
                    mounts: Vec::new(),
                });
            } else if let Some(name) = linux_name(fs.as_mut()) {
                let mounts = linux_mounts(fs.as_mut(), &specs);
                let mut drives = alloc::vec![id];
                for (_, volume) in &mounts {
                    if !drives.contains(volume) {
                        drives.push(volume.clone());
                    }
                }
                found.push(System {
                    name,
                    family: Family::Linux,
                    drives,
                    letters: Vec::new(),
                    profiles: Vec::new(),
                    mounts,
                });
            }
        }
        number_duplicates(&mut found);
        *super::installs::CACHE.lock() = Some((super::volumes_generation(), found.clone()));
        found
    }

    /// Lets go of nothing but makes room: the current volume goes to the background so that the next mount does not
    /// replace it (the explorer mounts all drives of a system one after the other).
    pub fn keep_current(&mut self) {
        if self.mounted.is_some() {
            let _ = self.hold_current();
        }
    }

    /// `lsos`: the installed systems and their volumes.
    pub(super) fn lsos(&mut self) {
        let systems = self.systems();
        if systems.is_empty() {
            println!("no other operating system found");
        }
        for s in &systems {
            if !s.mounts.is_empty() {
                let shown: Vec<String> = s.mounts.iter().map(|(point, id)| format!("{point}: {id}")).collect();
                println!("{}  ({}); mounts: {}", s.name, s.drives[0], shown.join(", "));
            } else if s.letters.is_empty() {
                println!("{}  ({})", s.name, s.drives.join(", "));
            } else {
                let shown: Vec<String> = s.letters.iter().map(|(c, id)| format!("{c}: {id}")).collect();
                println!("{}  ({}); on its own drives: {}", s.name, s.drives[0], shown.join(", "));
            }
        }
    }
}
