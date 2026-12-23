//! Every text console has its own `Files`, so the same volume could be mounted twice: two drivers with two caches
//! writing one disk would destroy it. A volume mounted read-write on one console cannot be mounted on another, and a
//! volume mounted anywhere cannot be mounted read-write on another console. Read-only on several consoles is fine.

use crate::sync::Lock;
use alloc::string::String;
use alloc::vec::Vec;

/// (volume, console, writable) of every mounted volume.
static CLAIMS: Lock<Vec<(String, u8, bool)>> = Lock::new(Vec::new());

/// Notes that the caller's console mounts `name`; refused if another console stands in the way.
pub fn claim(name: &str, writable: bool) -> Result<(), &'static str> {
    let vt = crate::task::console();
    let mut claims = CLAIMS.lock();
    if writable && given_to_guest(&claims, name) {
        return Err("a guest reads this disk");
    }
    if disk_held(&claims, name) {
        return Err("the partition table of this disk is being changed");
    }
    if claims.iter().any(|(n, owner, w)| n == name && *owner != vt && (writable || *w)) {
        return Err(if writable {
            "mounted on another console (tty shows them): unmount it there, or mount it here without -w"
        } else {
            "mounted read-write on another console (tty shows them): unmount it there first"
        });
    }
    // a console may hold several volumes (files/held.rs): only an older claim of the same volume is replaced
    claims.retain(|(n, owner, _)| *owner != vt || n != name);
    claims.push((String::from(name), vt, writable));
    Ok(())
}

/// The caller's console let go of one volume.
pub fn release_one(name: &str) {
    let vt = crate::task::console();
    CLAIMS.lock().retain(|(n, owner, _)| *owner != vt || n != name);
}

/// The caller's console has nothing mounted any more.
pub fn release() {
    let vt = crate::task::console();
    CLAIMS.lock().retain(|(_, owner, _)| *owner != vt);
}

/// Is `name` mounted on any console (read-only or read-write)?
pub fn held_anywhere(name: &str) -> bool {
    CLAIMS.lock().iter().any(|(n, ..)| n == name)
}

/// Proof that nobody else has `name` mounted: mkfs, scrub and fsck work on the raw volume and must not race with a
/// mount that appears in the middle of the run. Taken in one step (check and claim under one lock); the volume is
/// free for mounting again when this is dropped.
pub struct Exclusive(String);

/// Owner number of an exclusive claim: no console has it, so `release` of a console never drops it.
const NOBODY: u8 = u8::MAX;

/// Claims `name` for a raw operation, or says that it is mounted somewhere.
pub fn exclusive(name: &str) -> Result<Exclusive, &'static str> {
    let mut claims = CLAIMS.lock();
    if claims.iter().any(|(n, ..)| n == name) || given_to_guest(&claims, name) || disk_held(&claims, name) {
        return Err("mounted or in use: unmount it first (on every console)");
    }
    claims.push((String::from(name), NOBODY, true));
    Ok(Exclusive(String::from(name)))
}

/// Claims every volume of disk `disk` at once, for a change of its partition table.
pub fn exclusive_disk(disk: usize) -> Result<Exclusive, &'static str> {
    let name = alloc::format!("d{disk}");
    let mut claims = CLAIMS.lock();
    if claims.iter().any(|(n, ..)| disk_of(n) == name) {
        return Err("a volume of this disk is mounted or in use: unmount it first (on every console)");
    }
    claims.push((name.clone(), NOBODY, true));
    Ok(Exclusive(name))
}

/// Whether the whole disk of `name` is held for a change of its partition table.
fn disk_held(claims: &[(String, u8, bool)], name: &str) -> bool {
    claims.iter().any(|(n, owner, writable)| *owner == NOBODY && *writable && n == disk_of(name))
}

/// Keeps `name` from being mounted read-write anywhere while this lives; read-only mounts may stay. For a guest
/// that reads a whole disk.
pub struct ReadOnly(String);

/// The disk of a volume: `d0` for `d0p1`.
fn disk_of(name: &str) -> &str {
    name.split_once('p').map_or(name, |(disk, _)| disk)
}

/// Whether the whole disk of `name` is held for a guest that reads it: nothing on it may be written then.
fn given_to_guest(claims: &[(String, u8, bool)], name: &str) -> bool {
    claims.iter().any(|(n, owner, writable)| *owner == NOBODY && !*writable && n == disk_of(name))
}

/// Refused while `name` is mounted read-write or in use.
pub fn read_only(name: &str) -> Result<ReadOnly, &'static str> {
    let mut claims = CLAIMS.lock();
    if claims.iter().any(|(n, _, writable)| (n == name || disk_of(n) == name) && *writable) {
        return Err("a volume of the disk is mounted read-write or in use: unmount it first (on every console)");
    }
    claims.push((String::from(name), NOBODY, false));
    Ok(ReadOnly(String::from(name)))
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let mut claims = CLAIMS.lock();
        if let Some(at) = claims.iter().position(|(n, owner, w)| *owner == NOBODY && !*w && *n == self.0) {
            claims.remove(at);
        }
    }
}

impl Drop for Exclusive {
    fn drop(&mut self) {
        CLAIMS.lock().retain(|(n, owner, _)| *owner != NOBODY || *n != self.0);
    }
}
