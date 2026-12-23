//! Where a Windows program may write on the volumes of an installed Windows (#77): below its own folder, the user
//! profile and the temporary folders. The program is foreign code, so everything else of that system stays as it is,
//! even on a volume that is mounted read-write. Volumes that belong to no installation are not restricted here.
//!
//! The Startup folder and the user's registry hives lie in the profile and stay closed: a change there would act on
//! the next start of that Windows. Dirty and hibernated NTFS volumes never mount read-write (`ntfs/mod.rs`).

use super::Files;
use super::installs::{system_for, user_of};
use super::osdetect::{Family, System};
use super::route::Spot;
use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;

/// What a program is told for a write outside its folders.
pub const REFUSED_SCOPE: &str = "outside the program's folder, the user profile and temp";

/// The places of one program: volume id and path.
struct Allowed<'a> {
    folder: (&'a str, &'a str),
    profile: Option<(&'a str, &'a str)>, // the system volume and the user's name
    system: Option<&'a str>,             // the system volume, for `\Windows\Temp`
}

impl Files {
    /// May the Windows program `program` change `path`? `Ok` for everything that belongs to no installed Windows.
    pub fn program_may_write(&mut self, program: &str, path: &str) -> Result<()> {
        // a path that leads nowhere fails with its own error later
        let Ok(spot) = self.spot(path) else { return Ok(()) };
        let systems = self.systems_cached();
        let windows = |s: &&System| s.family == Family::Windows;
        if !systems.iter().filter(windows).any(|s| s.drives.contains(&spot.id)) {
            return Ok(());
        }
        let program = self.spot(program)?;
        let folder = program.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let own = system_for(&systems, &program.id);
        let started_as = own.and_then(|s| self.run_as.clone().filter(|u| s.profiles.contains(u)));
        let user = started_as.or_else(|| own.and_then(user_of));
        let system = own.and_then(|s| s.drives.first()).map(String::as_str);
        let allowed = Allowed { folder: (&program.id, folder), profile: system.zip(user.as_deref()), system };
        let system_volumes: Vec<&str> =
            systems.iter().filter(windows).filter_map(|s| s.drives.first()).map(String::as_str).collect();
        // the place as named, and where its symbolic links lead: both must be inside
        let resolved = self.resolve(&spot)?;
        if ![&spot, &resolved].iter().all(|s| inside(s, &allowed, &system_volumes)) {
            return Err(REFUSED_SCOPE);
        }
        match self.mounted_list().iter().any(|(id, writable, _)| *id == spot.id && *writable) {
            true => Ok(()),
            false => Err("read-only filesystem"),
        }
    }
}

/// Equal as NTFS compares names, and never more than that: a character that only lowercases to an ASCII letter
/// (the Kelvin sign) is another name there.
pub(super) fn same_name(a: &str, b: &str) -> bool {
    let same = |a: char, b: char| {
        a.eq_ignore_ascii_case(&b) || (!a.is_ascii() && !b.is_ascii() && a.to_lowercase().eq(b.to_lowercase()))
    };
    a.chars().count() == b.chars().count() && a.chars().zip(b.chars()).all(|(a, b)| same(a, b))
}

/// The names of a path, without the dots and spaces that Windows drops at their ends.
fn names(path: &str) -> Vec<&str> {
    path.split('/').map(|p| p.trim_end_matches(['.', ' '])).filter(|p| !p.is_empty()).collect()
}

/// The names below `top` if `path` lies strictly inside it.
fn below<'a>(path: &'a [&'a str], top: &[&str]) -> Option<&'a [&'a str]> {
    let inside = path.len() > top.len() && top.iter().zip(path).all(|(a, b)| same_name(a, b));
    inside.then(|| &path[top.len()..])
}

/// A folder of a program that is no place to write into: a whole volume, Windows itself, or a folder that holds all
/// programs or all users.
fn shared_folder(folder: &[&str], on_system: bool) -> bool {
    const SHARED: [&str; 4] = ["Users", "Program Files", "Program Files (x86)", "ProgramData"];
    let Some(first) = folder.first() else { return true };
    on_system && (same_name(first, "Windows") || (folder.len() == 1 && SHARED.iter().any(|s| same_name(first, s))))
}

/// What of the profile stays closed: the user's registry hives and the Startup folder, also under a short name
/// (`STARTM~1`) that the volume may know them by.
fn closed_in_profile(rest: &[&str]) -> bool {
    const HIVES: [&str; 2] = ["ntuser.", "usrclass.dat"];
    let short = |n: &str| n.as_bytes().windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit());
    let hive = |n: &str| HIVES.iter().any(|h| n.get(..h.len()).is_some_and(|head| head.eq_ignore_ascii_case(h)));
    // the Startup folder lies under AppData: no short name there, it could be any folder on the way to it
    let in_app_data = rest.first().is_some_and(|n| same_name(n, "AppData"));
    rest.iter().any(|n| same_name(n, "Startup"))
        || rest.last().is_some_and(|n| hive(n))
        || (rest.len() == 1 && short(rest[0]))
        || (in_app_data && rest.iter().any(|n| short(n)))
}

/// Is `spot` strictly inside one of the program's places?
fn inside(spot: &Spot, allowed: &Allowed, system_volumes: &[&str]) -> bool {
    let path = names(&spot.path);
    // whichever rule allows the place: what stays closed in a profile stays closed, also for a program in there
    if system_volumes.contains(&spot.id.as_str())
        && let Some([_, rest @ ..]) = below(&path, &["Users"])
        && closed_in_profile(rest)
    {
        return false;
    }
    let own = names(allowed.folder.1);
    let on_system = system_volumes.contains(&allowed.folder.0);
    if spot.id == allowed.folder.0 && !shared_folder(&own, on_system) && below(&path, &own).is_some() {
        return true;
    }
    if let Some((volume, user)) = allowed.profile
        && spot.id == volume
        && below(&path, &["Users", user]).is_some()
    {
        return true;
    }
    allowed.system == Some(spot.id.as_str()) && below(&path, &["Windows", "Temp"]).is_some()
}

/// Checks of the rule, for `selftest`.
pub fn selftest() -> bool {
    let system = ["d0p3"];
    let game = Allowed { folder: ("d0p3", "/Games/One"), profile: Some(("d0p3", "Anna")), system: Some("d0p3") };
    let may = |a: &Allowed, id: &str, path: &str| {
        inside(&Spot { id: String::from(id), path: String::from(path) }, a, &system)
    };
    let in_windows = Allowed { folder: ("d0p3", "/Windows/System32"), ..game };
    let at_root = Allowed { folder: ("d1p1", ""), ..game };
    let in_profile = Allowed { folder: ("d0p3", "/Users/Anna"), ..game };
    let in_roaming = Allowed { folder: ("d0p3", "/Users/Anna/AppData/Roaming"), ..game };
    let startup = "/Users/Anna/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/a.bat";
    may(&in_profile, "d0p3", "/Users/Anna/save.dat")
        && !may(&in_profile, "d0p3", "/Users/Anna/NTUSER.DAT")
        && !may(&in_roaming, "d0p3", startup)
        && may(&game, "d0p3", "/games/one/save.dat")
        && may(&game, "d0p3", "/Users/anna/AppData/Local/Temp/x")
        && may(&game, "d0p3", "/Windows/Temp/x")
        && !may(&game, "d0p3", "/Games/One")
        && !may(&game, "d0p3", "/Games/OneMore/x")
        && !may(&game, "d1p1", "/Games/One/save.dat")
        && !may(&game, "d0p3", "/Users/Bob/x")
        && !may(&game, "d0p3", "/Users/Anna\u{212A}/x")
        && !may(&game, "d0p3", "/Windows/notepad.exe")
        && !may(&game, "d0p3", "/Users/Anna/NTUSER.DAT")
        && !may(&game, "d0p3", "/Users/Anna/NTUSER~1.DAT")
        && !may(&game, "d0p3", "/Users/Anna/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup./a.bat")
        && !may(&game, "d0p3", "/Users/Anna/AppData/Roaming/MICROS~1/Windows/x")
        && !may(&in_windows, "d0p3", "/Windows/System32/drivers/x")
        && !may(&at_root, "d1p1", "/x")
}
