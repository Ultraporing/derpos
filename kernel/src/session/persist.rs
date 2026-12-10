//! Reading and writing `derpos.users` on the boot volume (the way `settings` does for `derpos.conf`). A change
//! counts only when it was written and read back identical: an account that cannot persist is not created.
//!
//! An existing store is changed in place (the same clusters are overwritten), not written anew: a new copy would
//! leave the old one, with its hashes, in the freed clusters, where a duress wipe could not find it. The price: a
//! power cut during the write leaves a damaged store, which keeps the system locked (fail closed).
//!
//! On the system volume DSystem (DerpFS, copy-on-write, #62) nothing is changed in place: every write is one
//! transaction, so a power cut leaves the old or the new store, never a damaged one. The price there: older copies
//! stay in freed blocks until they are used again, where a duress wipe cannot reach them (docs/security.md).

use super::store::{self, Store};
use crate::fs::FileSystem;
use crate::settings::boot::boot_volume;
use alloc::format;
use alloc::string::String;
use alloc::vec;

pub enum Loaded {
    /// No store (or no boot volume to read it from): no login.
    Missing,
    Accounts(Store),
    /// The file is there but cannot be used.
    Damaged(&'static str),
}

fn path() -> String {
    format!("/{}", store::FILE_NAME)
}

/// Reads the store (read only). Call it while the shell has no volume mounted.
pub fn load() -> Loaded {
    // fail closed: damaging the system volume must not turn the login off
    if crate::settings::system::damaged() {
        return Loaded::Damaged("the system volume DSystem is damaged");
    }
    let Ok((mut fs, _)) = boot_volume(false) else { return Loaded::Missing };
    let path = path();
    match fs.stat(&path) {
        Ok(entry) if entry.size > store::MAX_BYTES as u64 => return Loaded::Damaged("too large"),
        Ok(_) => {}
        Err(_) => return Loaded::Missing,
    }
    match fs.read_file(&path) {
        Ok(data) => store::parse(&data).map_or_else(Loaded::Damaged, Loaded::Accounts),
        Err(_) => Loaded::Missing,
    }
}

/// Puts `data` into the file `path`: in place if it exists (a shorter text has its old tail zeroed before the file is
/// cut), as a new file otherwise.
fn write_in_place(fs: &mut dyn FileSystem, path: &str, data: &[u8]) -> crate::block::Result<()> {
    let Ok(old) = fs.stat(path) else { return fs.write_file(path, data) };
    if !fs.ranges() {
        return fs.write_file(path, data);
    }
    fs.write_at(path, 0, data)?;
    let len = data.len() as u64;
    if old.size > len {
        let tail = usize::try_from(old.size - len).map_err(|_| "file too large")?;
        fs.write_at(path, len, &vec![0; tail])?;
        fs.set_len(path, len)?;
    }
    Ok(())
}

/// Writes the store, then reads it back from a fresh mount and compares. Needs a writable boot volume and no
/// volume mounted by the shell (two mounts of one volume would corrupt it): the caller checks that.
pub fn save(store: &Store) -> Result<(), String> {
    let text = store::to_text(store);
    if store::parse(text.as_bytes()).ok().as_ref() != Some(store) {
        return Err(String::from("the account file would not read back as written (nothing was changed)"));
    }
    let cannot = |why: &str| {
        format!("the boot volume cannot be written ({why}), so the account would be lost at the next start")
    };
    let _turn = crate::settings::boot::writing().map_err(|e| cannot(e))?;
    let (mut fs, _) = boot_volume(true).map_err(|e| cannot(e))?;
    write_in_place(fs.as_mut(), &path(), text.as_bytes()).map_err(|e| cannot(e))?;
    fs.sync().map_err(|e| cannot(e))?;
    drop(fs);
    let (mut fs, _) = boot_volume(false).map_err(|e| cannot(e))?;
    match fs.read_file(&path()) {
        // and it must read as what was meant: a file the next start would call damaged locks everybody out
        Ok(data) if data == text.as_bytes() && store::parse(&data).is_ok_and(|s| s == *store) => Ok(()),
        _ => Err(cannot("it did not keep the file")),
    }
}

/// Overwrites a file of the boot volume's root with zeros in place, then removes it. Only DerpOS's own files are
/// given here; nothing else of any disk is touched. True if the file is gone (or was never there).
pub fn scrub(name: &str) -> bool {
    let Ok(_turn) = crate::settings::boot::writing() else { return false };
    let Ok((mut fs, _)) = boot_volume(true) else { return false };
    let path = format!("/{name}");
    let Ok(entry) = fs.stat(&path) else { return true };
    if let Ok(size) = usize::try_from(entry.size) {
        // a driver without in-place writes would write a new chain and leave the old one: skip the overwrite then
        if fs.ranges() && size > 0 {
            let _ = fs.write_at(&path, 0, &vec![0; size]);
            let _ = fs.sync();
        }
    }
    let removed = fs.remove(&path).is_ok();
    let _ = fs.sync();
    removed
}
