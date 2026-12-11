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

    /// What a Windows program asks for once (`Request::Installation`): `key=value` lines. `volume` is where the
    /// program runs; the others only if its volume belongs to a detected Windows: `name`, `system` (the volume of
    /// `\Windows`), `letter=C d0p2` per drive letter, `profile` (the user folder name).
    pub fn installation_text(&mut self) -> String {
        let Some(current) = self.mounted_volume.as_ref().map(|(id, _)| id.clone()) else { return String::new() };
        let mut text = format!("volume={current}\n");
        let systems = self.systems_cached();
        // the Windows lying on this volume first, else any whose letters list it
        let found = systems
            .iter()
            .find(|s| s.family == Family::Windows && s.drives.first() == Some(&current))
            .or_else(|| systems.iter().find(|s| s.family == Family::Windows && s.drives.contains(&current)));
        let Some(system) = found else { return text };
        text += &format!("name={}\nsystem={}\n", system.name, system.drives[0]);
        for (letter, id) in &system.letters {
            text += &format!("letter={letter} {id}\n");
        }
        if let Some(profile) = &system.profile {
            text += &format!("profile={profile}\n");
        }
        text
    }
}
