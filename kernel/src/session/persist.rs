//! Reading and writing `derpos.users` on the boot volume (the way `settings` does for `derpos.conf`). A change
//! counts only when it was written and read back identical: an account that cannot persist is not created.

use super::store::{self, Account};
use crate::settings::boot::boot_volume;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub enum Loaded {
    /// No store (or no boot volume to read it from): no login.
    Missing,
    Accounts(Vec<Account>),
    /// The file is there but cannot be used.
    Damaged(&'static str),
}

fn path() -> String {
    format!("/{}", store::FILE_NAME)
}

/// Reads the store (read only). Call it while the shell has no volume mounted.
pub fn load() -> Loaded {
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

/// Writes the store, then reads it back from a fresh mount and compares. Needs a writable boot volume and no
/// volume mounted by the shell (two mounts of one volume would corrupt it): the caller checks that.
pub fn save(accounts: &[Account]) -> Result<(), String> {
    let text = store::to_text(accounts);
    let cannot = |why: &str| {
        format!("the boot volume cannot be written ({why}), so the account would be lost at the next start")
    };
    let (mut fs, _) = boot_volume(true).map_err(|e| cannot(e))?;
    fs.write_file(&path(), text.as_bytes()).map_err(|e| cannot(e))?;
    fs.sync().map_err(|e| cannot(e))?;
    drop(fs);
    let (mut fs, _) = boot_volume(false).map_err(|e| cannot(e))?;
    match fs.read_file(&path()) {
        Ok(data) if data == text.as_bytes() => Ok(()),
        _ => Err(cannot("it did not keep the file")),
    }
}
