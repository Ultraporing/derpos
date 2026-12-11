//! Finds installed operating systems on the volumes (`lsos`, issue #74). Detection only reads: every volume is opened
//! read-only for a few lookups and closed again. Foreign volumes are hostile input: names are cut and cleaned.

use super::Files;
use crate::fs::{FileSystem, Kind};
use crate::println;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest name kept from a foreign `os-release`.
const NAME_MAX: usize = 48;
/// An `os-release` is a few hundred bytes; anything bigger is not read.
const OS_RELEASE_MAX: usize = 16 * 1024;

/// What kind of system an installation is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Windows,
    Linux,
}

/// One installed system with the volumes that belong to it. The mapping is many-to-many: a data volume may be
/// listed by several systems (the part that reads `MountedDevices` and `fstab` fills the other drives in later).
pub struct System {
    /// "Windows", "Debian GNU/Linux 12 (bookworm)", numbered ("Windows #2") when the name occurs twice.
    pub name: String,
    pub family: Family,
    /// The volume ids (`d1p2`) of this system; the first one holds the system itself.
    pub drives: Vec<String>,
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
        let mut found = Vec::new();
        for id in ids {
            let Ok(mut fs) = self.open_read_only(&id) else { continue };
            if is_windows(fs.as_mut()) {
                found.push(System { name: String::from("Windows"), family: Family::Windows, drives: alloc::vec![id] });
            } else if let Some(name) = linux_name(fs.as_mut()) {
                found.push(System { name, family: Family::Linux, drives: alloc::vec![id] });
            }
        }
        number_duplicates(&mut found);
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
            println!("{}  ({})", s.name, s.drives.join(", "));
        }
    }
}
