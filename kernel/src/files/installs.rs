//! The installation a Windows program runs under (#74): the drive letters and folders of the Windows it belongs to.
//! The program's volume (the one it was started from) decides which installation: the system found on it, or the
//! one whose drives list it. Two Windows on one machine each get their own letters; the same partition may be D: in
//! one and E: in the other. Without a detected installation the answer is empty and the program sees one volume.

use super::Files;
use super::osdetect::{Family, System};
use crate::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The systems found last, with the generation of the volume list they belong to (filled by `Files::systems`).
pub(super) static CACHE: Mutex<Option<(u32, Vec<System>)>> = Mutex::new(None);

impl Files {
    /// The systems, from the cache while no disk came or went (detection opens every volume).
    pub fn systems_cached(&mut self) -> Vec<System> {
        let now = super::volumes_generation();
        if let Some((generation, list)) = CACHE.lock().as_ref()
            && *generation == now
        {
            return list.clone();
        }
        self.systems()
    }

    /// The system the user picked last (a click in the explorer): a program on a volume that several Windows
    /// installations list runs under it. It only counts for a volume that system lists.
    pub fn prefer_system(&mut self, name: &str) {
        self.preferred_system = Some(String::from(name));
    }

    /// What a Windows program asks for once (`Request::Installation`): `key=value` lines. `volume` is where the
    /// program runs; the others only if its volume belongs to a detected Windows: `name`, `system` (the volume of
    /// `\Windows`), `letter=C d0p2` per drive letter, `profile` (the user folder name).
    pub fn installation_text(&mut self) -> String {
        let Some(current) = self.mounted_volume.as_ref().map(|(id, _)| id.clone()) else { return String::new() };
        let mut text = format!("volume={current}\n");
        let systems = self.systems_cached();
        let found = choose(&systems, &current, self.preferred_system.as_deref());
        let Some(system) = found else { return text };
        text += &format!("name={}\nsystem={}\n", system.name, system.drives[0]);
        for (letter, id) in &system.letters {
            text += &format!("letter={letter} {id}\n");
        }
        if let Some(profile) = pick_profile(&system.profiles, crate::session::logged_in().as_deref()) {
            text += &format!("profile={profile}\n");
        }
        text
    }
}

/// The user folder a program gets: the one named like the DerpOS user who is logged in (a convenience for choosing
/// the folder, not a login to Windows and no check of rights), else the only one there is; with several and no match
/// none is guessed.
fn pick_profile<'a>(profiles: &'a [String], user: Option<&str>) -> Option<&'a str> {
    let named = user.and_then(|u| profiles.iter().find(|p| p.eq_ignore_ascii_case(u)));
    named.or(if profiles.len() == 1 { profiles.first() } else { None }).map(String::as_str)
}

/// The Windows a program on volume `current` runs under: the one lying on it, then the one the user picked if it
/// lists the volume, else the first that lists it.
fn choose<'a>(systems: &'a [System], current: &str, preferred: Option<&str>) -> Option<&'a System> {
    let windows = |s: &&System| s.family == Family::Windows;
    let lists = |s: &&System| s.drives.iter().any(|d| d == current);
    systems
        .iter()
        .filter(windows)
        .find(|s| s.drives.first().map(String::as_str) == Some(current))
        .or_else(|| systems.iter().filter(windows).filter(lists).find(|s| Some(s.name.as_str()) == preferred))
        .or_else(|| systems.iter().filter(windows).find(lists))
}

pub fn selftest() -> bool {
    let system = |name: &str, drives: &[&str], family| System {
        name: String::from(name),
        family,
        drives: drives.iter().map(|d| String::from(*d)).collect(),
        letters: Vec::new(),
        profiles: Vec::new(),
        mounts: Vec::new(),
    };
    let all = [
        system("Windows 10", &["d0p2", "d1p1"], Family::Windows),
        system("Windows 11", &["d2p2", "d1p1"], Family::Windows),
        system("Linux", &["d3p1", "d1p1"], Family::Linux),
    ];
    fn name(s: Option<&System>) -> Option<&str> {
        s.map(|s| s.name.as_str())
    }
    let two = [String::from("Anna"), String::from("Bob")];
    pick_profile(&two, Some("bob")) == Some("Bob")
        && pick_profile(&two, Some("eve")).is_none()
        && pick_profile(&two, None).is_none()
        && pick_profile(&two[..1], Some("eve")) == Some("Anna")
        && pick_profile(&[], Some("eve")).is_none()
        && name(choose(&all, "d2p2", Some("Windows 10"))) == Some("Windows 11") // lying on it beats the pick
        && name(choose(&all, "d1p1", Some("Windows 11"))) == Some("Windows 11")
        && name(choose(&all, "d1p1", None)) == Some("Windows 10")
        && name(choose(&all, "d1p1", Some("Linux"))) == Some("Windows 10") // only Windows counts
        && name(choose(&all, "d9p9", Some("Windows 11"))).is_none()
}
