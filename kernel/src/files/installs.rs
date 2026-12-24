//! The installation a Windows program runs under (#74): the drive letters and folders of the Windows it belongs to.
//! The program's volume (the one it was started from) decides which installation: the system found on it, or the
//! one whose drives list it. Two Windows on one machine each get their own letters; the same partition may be D: in
//! one and E: in the other. Without a detected installation the answer is empty and the program sees one volume.
//!
//! Which user folder (profile) a program gets is a choice, prepared for a real login (docs/security.md, guest
//! identities): a user picked per system (explorer: right-click the system), a user for one start ("Run as", `run
//! --as`), else the one named like the logged-in DerpOS user, else the only one. None of it logs in to Windows.

use super::Files;
use super::osdetect::{Family, System};
use crate::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The systems found last, with the generation of the volume list they belong to (filled by `Files::systems`).
pub(super) static CACHE: Mutex<Option<(u32, Vec<System>)>> = Mutex::new(None);
/// The system the user picked last (a click in the explorer). It is global: the explorer and the terminal that runs a
/// program have `Files` of their own.
static PICKED: Mutex<Option<String>> = Mutex::new(None);
/// The user chosen per system name, for programs that are started the normal way (until the next start of DerpOS).
static USERS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// Programs the explorer started "as" a user: job number and user.
static RUN_AS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

/// A system was picked (clicked) in the explorer: programs on a volume it lists run under it.
pub fn pick_system(name: &str) {
    *PICKED.lock() = Some(String::from(name));
}

/// The user a program gets by default under `system`: the one chosen for it, else (see `pick_profile`) the one named
/// like the logged-in DerpOS user, else the only one.
pub fn user_of(system: &System) -> Option<String> {
    let chosen = USERS.lock().iter().find(|(n, _)| *n == system.name).map(|(_, u)| u.clone());
    let chosen = chosen.filter(|u| system.profiles.contains(u));
    chosen.or_else(|| pick_profile(&system.profiles, crate::session::logged_in().as_deref()).map(String::from))
}

/// Makes `user` (one of the system's profiles) the default of `system`.
pub fn set_user(system: &System, user: &str) {
    if system.profiles.iter().any(|p| p == user) {
        let mut users = USERS.lock();
        users.retain(|(n, _)| *n != system.name);
        users.push((system.name.clone(), String::from(user)));
    }
}

/// The program with job number `id` was started as `user`.
pub fn run_as_start(id: u32, user: &str) {
    let mut jobs = RUN_AS.lock();
    jobs.retain(|(j, _)| *j != id);
    if jobs.len() < 32 {
        jobs.push((id, String::from(user)));
    }
}

pub fn run_as_of(id: u32) -> Option<String> {
    RUN_AS.lock().iter().find(|(j, _)| *j == id).map(|(_, u)| u.clone())
}

pub fn run_as_end(id: u32) {
    RUN_AS.lock().retain(|(j, _)| *j != id);
}

/// The Windows a program on `volume` runs under (see `choose`), for the explorer's menus and display.
pub fn system_for<'a>(systems: &'a [System], volume: &str) -> Option<&'a System> {
    choose(systems, volume, PICKED.lock().as_deref())
}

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

    /// The user the next requests of a program are served for ("Run as", `run --as`); `None`: the default.
    /// Gives back what was set.
    pub fn set_run_as(&mut self, user: Option<String>) -> Option<String> {
        core::mem::replace(&mut self.run_as, user)
    }

    /// A file of `\Windows\<folder>` of the Windows the program runs under (its C runtime), read-only; of the first
    /// Windows there is for a program that belongs to none, and of the program's own volume if none is detected.
    pub fn windows_file(&mut self, folder: &str, name: &str) -> crate::process::Response {
        if name.contains('/') {
            return Err("not found");
        }
        let path = format!("/Windows/{folder}/{name}");
        let current = self.mounted_volume.as_ref().map(|(id, _)| id.clone()).unwrap_or_default();
        let systems = self.systems_cached();
        let first = || systems.iter().find(|s| s.family == Family::Windows);
        match system_for(&systems, &current).or_else(first).and_then(|s| s.drives.first()) {
            Some(id) => self.for_program(|files| files.read(&super::route::volume_path(id, &path))),
            None => self.read(&path),
        }
    }

    /// What a Windows program asks for once (`Request::Installation`): `key=value` lines. `volume` is where the
    /// program runs, `folder` the current folder there; the others only if its volume belongs to a detected Windows: `name`, `system` (the volume of
    /// `\Windows`), `letter=C d0p2` per drive letter, `profile` (the user folder name).
    pub fn installation_text(&mut self) -> String {
        let Some(current) = self.mounted_volume.as_ref().map(|(id, _)| id.clone()) else { return String::new() };
        let mut text = format!("volume={current}\n");
        // where relative names start; a name with a line break in it would be read as more lines
        let folder = self.absolute("");
        if !folder.contains(char::is_control) {
            text += &format!("folder={folder}\n");
        }
        let systems = self.systems_cached();
        let Some(system) = system_for(&systems, &current) else { return text };
        text += &format!("name={}\nsystem={}\n", system.name, system.drives[0]);
        for (letter, id) in &system.letters {
            text += &format!("letter={letter} {id}\n");
        }
        let started_as = self.run_as.clone().filter(|u| system.profiles.contains(u));
        if let Some(profile) = started_as.or_else(|| user_of(system)) {
            text += &format!("profile={profile}\n");
        }
        text
    }
}

/// The user folder a program gets without a choice: the one named like the DerpOS user who is logged in (a
/// convenience for choosing the folder, not a login to Windows and no check of rights), else the only one there is;
/// with several and no match none is guessed.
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
