//! The names of volumes (docs/volumes.md). Inside DerpOS a volume is `dXpY` (disk X, partition Y), but that number
//! changes with the port a disk sits on, so people see a name: the user's alias if one is set, else the label of
//! the file system or the GPT partition name, else `DBoot` for the partition the system started from, else the id.
//! The id stays visible as a detail (lsblk, Properties) and is always accepted.
//!
//! An alias is kept in `derpos.conf` under the volume's stable key: the GPT partition GUID, or on other disks the
//! serial of its file system, never under `dXpY`. Names are matched without case. Resolving a typed name tries
//! the id first, then aliases, then labels: a label on a foreign disk can never take the place of an id or alias.

use super::label::{self, sanitize};
use crate::part::Volume;
use crate::settings::volumes::is_id;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The default name of the partition the system started from.
pub const BOOT_NAME: &str = "DBoot";
/// The default name of the DerpFS system volume (#62, settings/system.rs).
pub const SYSTEM_NAME: &str = "DSystem";

/// GPT names that partitioning tools write by themselves: they say nothing about the volume.
const GENERIC: &[&str] = &[
    "basic data partition",
    "efi system partition",
    "efi system",
    "microsoft reserved partition",
    "linux filesystem",
    "linux filesystem data",
    "linux swap",
    "primary",
    "logical",
];

/// What is known about one volume's name (read once when the volumes are looked for).
#[derive(Clone)]
pub struct Ident {
    /// `dXpY`
    pub id: String,
    /// The stable key an alias is stored under; `None`: the volume has none, it cannot get an alias.
    pub key: Option<String>,
    /// File system label or GPT partition name, checked.
    pub label: Option<String>,
    /// The GPT partition GUID as text, for Properties.
    pub guid: Option<String>,
    /// The file system's serial or UUID as `label.rs` reads it (`ext-<hex>`, `fat-<hex>`, ...), for matching an fstab.
    pub serial: Option<String>,
    /// The partition the system started from.
    pub boot: bool,
    /// The system volume DSystem (settings/system.rs): found by the kernel, never by a label alone.
    pub system: bool,
}

/// A name that a label may not take: it would look like an id or like a default.
fn reserved(name: &str) -> bool {
    is_id(name) || name.eq_ignore_ascii_case(BOOT_NAME) || name.eq_ignore_ascii_case(SYSTEM_NAME)
}

/// A key as stored in `derpos.conf`: lower case letters, digits and `-` only.
fn key_text(prefix: &str, raw: &str) -> Option<String> {
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let clean = clean.to_ascii_lowercase();
    (clean.chars().filter(|c| c.is_ascii_alphanumeric() && *c != '0').count() >= 4)
        .then(|| format!("{prefix}-{}", &clean[..clean.len().min(64)]))
}

/// A GPT GUID as it is written (the first three fields are stored little-endian).
fn guid_text(b: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

impl Ident {
    /// Looks at the volume's first sectors. `boot`: it is the partition the system started from; `system`: it is
    /// the system volume.
    pub fn new(v: &Volume, boot: bool, system: bool) -> Ident {
        let found = label::probe(v);
        let gpt = v.gpt_name.is_some() && v.unique != [0; 16];
        let guid = gpt.then(|| guid_text(&v.unique));
        let key = match (&guid, &found.serial) {
            (Some(guid), _) => key_text("gpt", guid),
            (None, Some(serial)) => key_text("fs", serial),
            _ => None,
        };
        let usable = |name: Option<String>| name.and_then(|n| sanitize(&n)).filter(|n| !reserved(n));
        let part_name = usable(v.gpt_name.clone()).filter(|n| !GENERIC.contains(&n.to_ascii_lowercase().as_str()));
        Ident {
            id: format!("d{}p{}", v.disk, v.number),
            key,
            label: usable(found.label).or(part_name),
            guid,
            serial: found.serial,
            boot,
            system,
        }
    }

    /// The alias the user gave this volume, if any.
    pub fn alias<'a>(&self, aliases: &'a [(String, String)]) -> Option<&'a str> {
        let key = self.key.as_deref()?;
        aliases.iter().find(|(k, _)| k == key).map(|(_, name)| name.as_str())
    }

    /// The boot partition or the system volume: never ejected, its own files are guarded.
    pub fn holds_system(&self) -> bool {
        self.boot || self.system
    }

    /// The name without the alias: label, default or id.
    pub fn base_name(&self) -> String {
        match (&self.label, self.boot) {
            _ if self.system => String::from(SYSTEM_NAME),
            (Some(label), _) => label.clone(),
            (None, true) => String::from(BOOT_NAME),
            (None, false) => self.id.clone(),
        }
    }

    /// The name people see.
    pub fn display(&self, aliases: &[(String, String)]) -> String {
        self.alias(aliases).map_or_else(|| self.base_name(), String::from)
    }

    /// The name with the id behind it when they differ: `Games (d1p2)`.
    pub fn titled(&self, aliases: &[(String, String)]) -> String {
        let name = self.display(aliases);
        if name == self.id { name } else { format!("{name} ({})", self.id) }
    }
}

/// The current aliases (key, name) from the settings.
pub fn aliases() -> Vec<(String, String)> {
    crate::settings::get().aliases
}

/// Which of `idents` a typed name means: the id first, then an alias, then a label or default name. `Err` if no
/// volume has the name, or more than one has it as label.
pub fn resolve(idents: &[Ident], name: &str) -> Result<usize, &'static str> {
    let name = name.trim();
    if let Some(at) = idents.iter().position(|i| i.id.eq_ignore_ascii_case(name)) {
        return Ok(at);
    }
    let aliases = aliases();
    // two volumes with one key (a cloned disk) share the alias: then only the id says which
    let mut aliased =
        idents.iter().enumerate().filter(|(_, i)| i.alias(&aliases).is_some_and(|a| a.eq_ignore_ascii_case(name)));
    match (aliased.next(), aliased.next()) {
        (Some((at, _)), None) => return Ok(at),
        (Some(_), Some(_)) => {
            return Err("two volumes carry this alias (a cloned disk?): use the id from lsblk (d1p2)");
        }
        _ => {}
    }
    let mut matching = idents.iter().enumerate().filter(|(_, i)| i.base_name().eq_ignore_ascii_case(name));
    match (matching.next(), matching.next()) {
        (Some((at, _)), None) => Ok(at),
        (Some(_), Some(_)) => Err("more than one volume has this name: use the id from lsblk (d1p2)"),
        (None, _) => Err("no such volume (see lsblk)"),
    }
}

/// Checks of the sanitising and of the rules for labels, for `selftest`.
pub fn selftest() -> bool {
    let long = "x".repeat(40);
    sanitize("Evil\u{202E}txt.exe\u{7}").as_deref() == Some("Eviltxt.exe")
        && sanitize("A\u{1b}[2J  B\u{200B}\u{2066}").as_deref() == Some("A[2J B")
        && sanitize(" \t\u{FEFF} ").is_none()
        && sanitize(&long).is_some_and(|s| s.chars().count() == label::MAX_NAME)
        && reserved("d0p1")
        && reserved("dboot")
        && !reserved("Data")
        && key_text("gpt", "00000000-0000-0000-0000-000000000000").is_none()
        && key_text("fs", "fat-1234abcd").as_deref() == Some("fs-fat-1234abcd")
}
