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
