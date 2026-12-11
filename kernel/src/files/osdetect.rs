//! Finds installed operating systems on the volumes (`lsos`, issue #74). Detection only reads: every volume is opened
//! read-only for a few lookups and closed again. Foreign volumes are hostile input: names are cut and cleaned.

use super::Files;
use super::drivemap::{self, VolumeKey};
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
    /// Windows: the one user profile folder under `\Users` (none or several: `None`, the program is not guessed for).
    pub profile: Option<String>,
}

fn is_dir(entries: &[crate::fs::DirEntry], name: &str) -> bool {
    entries.iter().any(|e| e.name.eq_ignore_ascii_case(name) && matches!(e.kind, Kind::Directory))
}

fn has_file(entries: &[crate::fs::DirEntry], name: &str) -> bool {
    entries.iter().any(|e| e.name.eq_ignore_ascii_case(name) && !matches!(e.kind, Kind::Directory))
}

/// Windows: `\Windows\System32\config\SYSTEM` and `ntoskrnl.exe`, both found by listing (never by reading them).
fn is_windows(fs: &mut dyn FileSystem) -> bool {
    let root = fs.list("/").unwrap_or_default();
    if !is_dir(&root, "Windows") {
        return false;
    }
    let system32 = fs.list("/Windows/System32").unwrap_or_default();
    if !has_file(&system32, "ntoskrnl.exe") || !is_dir(&system32, "config") {
        return false;
    }
    has_file(&fs.list("/Windows/System32/config").unwrap_or_default(), "SYSTEM")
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

/// The only real user folder under `\Users`: not `Public`, `Default`, `All Users`; plain printable ASCII, short.
fn windows_profile(fs: &mut dyn FileSystem) -> Option<String> {
    const SKIP: [&str; 5] = ["Public", "Default", "Default User", "All Users", "Default.migrated"];
    let users = fs.list("/Users").ok()?;
    let mut own = users
        .iter()
        .filter(|e| matches!(e.kind, Kind::Directory) && !SKIP.iter().any(|s| e.name.eq_ignore_ascii_case(s)));
    let first = own.next()?;
    let clean = first.name.len() <= 64
        && first.name.bytes().all(|b| (b' '..=b'~').contains(&b) && !b"\\/:*?\"<>|%".contains(&b));
    (own.next().is_none() && clean).then(|| first.name.clone())
}

/// Linux: the name from `/etc/os-release` (`PRETTY_NAME`, else `NAME`), plain printable ASCII and short.
fn linux_name(fs: &mut dyn FileSystem) -> Option<String> {
    let etc = fs.list("/etc").ok()?;
    let entry = etc.iter().find(|e| e.name == "os-release" && !matches!(e.kind, Kind::Directory))?;
    if entry.size > OS_RELEASE_MAX as u64 {
        return None;
    }
    let text = fs.read_file("/etc/os-release").ok()?;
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
        let mut found = Vec::new();
        for id in ids {
            let Ok(mut fs) = self.open_read_only(&id) else { continue };
            if is_windows(fs.as_mut()) {
                let letters = windows_letters(fs.as_mut(), &keys);
                // the volume the system lies on first, then the other drives it knows
                let mut drives = alloc::vec![id];
                for (_, volume) in &letters {
                    if !drives.contains(volume) {
                        drives.push(volume.clone());
                    }
                }
                found.push(System {
                    name: String::from("Windows"),
                    family: Family::Windows,
                    drives,
                    letters,
                    profile: windows_profile(fs.as_mut()),
                });
            } else if let Some(name) = linux_name(fs.as_mut()) {
                found.push(System {
                    name,
                    family: Family::Linux,
                    drives: alloc::vec![id],
                    letters: Vec::new(),
                    profile: None,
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
            if s.letters.is_empty() {
                println!("{}  ({})", s.name, s.drives.join(", "));
            } else {
                let shown: Vec<String> = s.letters.iter().map(|(c, id)| format!("{c}: {id}")).collect();
                println!("{}  ({}); on its own drives: {}", s.name, s.drives[0], shown.join(", "));
            }
        }
    }
}
