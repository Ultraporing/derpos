//! The boot files of the volume the system started from (#61). That volume is used like any other, read-write
//! after `mount -w` or the explorer's remount, but a change to what the firmware starts would stop the machine
//! from starting (and on a Secure Boot machine the signed kernel cannot simply be put back). So these changes
//! need a second word: `-f` in the shell (rm, write, cp, mv), a confirmation in the explorer:
//!
//! - writing, removing or renaming an EFI program (`/EFI/**/*.efi`: the DerpOS kernel `EFI/BOOT/BOOTX64.EFI`, and
//!   the boot managers of other systems that share the partition),
//! - removing or renaming `/EFI` or anything in it,
//! - removing or renaming `derpos.conf` and `derpos.users` (they stay editable: writing them needs no `-f`).
//!
//! `derpos.users` and `derpos.conf` hold password hashes and what DerpOS does at start: a program (also a DOS
//! program) can neither read nor change a file of that name in the root of any volume, with or without `-f`.
//!
//! Every way into the files goes through `Files`, so programs, the DOS machine and the editor meet the same guard,
//! and only the shell's `-f` and the explorer's confirmation (`forced`) open it, for one command.

use super::Files;
use super::route::Spot;
use crate::block::Result;

pub const REFUSED: &str =
    "a boot file of the volume the system started from: the system may not start any more (add -f to change it anyway)";

pub const PRIVATE: &str = "DerpOS's own settings and accounts are closed to programs";

/// The path as FAT and NTFS find it: without the dots and spaces at the end of its names, in lower case.
pub(super) fn folded(path: &str) -> alloc::string::String {
    let parts: alloc::vec::Vec<&str> = path.split('/').map(|p| p.trim_end_matches(['.', ' '])).collect();
    parts.join("/").trim_end_matches('/').chars().flat_map(char::to_lowercase).collect()
}

/// Is this one of DerpOS's own files that no program may see? `path` is absolute and normalized.
pub fn private(path: &str) -> bool {
    let p = folded(path);
    // a record of an accepted firmware licence is the user's word, not a program's
    let accepted = p.starts_with("/firmware/") && p.ends_with(".accepted");
    accepted || matches!(p.as_str(), "/derpos.conf" | "/derpos.users")
}

/// The folder of the firmware and its acceptance records. A program that could make, move or remove it could put a
/// folder of its own, records and all, in its place.
pub fn firmware_folder(path: &str) -> bool {
    folded(path) == "/firmware"
}

/// Would this change touch a boot file? `removal`: `path` is removed or renamed (a folder with all it holds).
pub fn guarded(path: &str, removal: bool) -> bool {
    let p = folded(path);
    let in_efi = p == "/efi" || p.starts_with("/efi/");
    let program = p.starts_with("/efi/") && p.ends_with(".efi");
    let own = p == "/derpos.conf" || p == "/derpos.users";
    program || (removal && (in_efi || own))
}

impl Files {
    /// Is the volume the system started from mounted on this console (current or in the background)?
    pub fn is_boot_mounted(&self) -> bool {
        self.boot_mounted_anywhere()
    }

    /// Would changing `path` (relative or absolute) touch a boot file of the boot volume?
    pub fn is_guarded(&self, path: &str, removal: bool) -> bool {
        self.place(path).is_ok_and(|spot| self.is_boot_file(&spot, removal))
    }

    fn is_boot_file(&self, spot: &Spot, removal: bool) -> bool {
        self.is_boot_volume(&spot.id) && guarded(&spot.path, removal)
    }

    /// Runs `serve` for a request that comes from a program: DerpOS's own files stay closed to it.
    pub fn for_program<T>(&mut self, serve: impl FnOnce(&mut Files) -> T) -> T {
        let before = core::mem::replace(&mut self.program, true);
        let result = serve(self);
        self.program = before;
        result
    }

    /// Refuses a program one of DerpOS's own files, the write overlay (overlay.rs) among them.
    pub(super) fn keep_private(&self, spot: &Spot) -> Result<()> {
        if self.program && (private(&spot.path) || self.in_store(spot)) { Err(PRIVATE) } else { Ok(()) }
    }

    /// Refuses a program that makes, moves, removes or overwrites the firmware folder.
    pub(super) fn keep_folder(&self, spot: &Spot) -> Result<()> {
        if self.program && firmware_folder(&spot.path) { Err(PRIVATE) } else { Ok(()) }
    }

    /// Refuses a change of a boot file unless `-f` or a confirmation opened the guard.
    pub(super) fn guard(&self, spot: &Spot, removal: bool) -> Result<()> {
        self.keep_private(spot)?;
        self.keep_folder(spot)?;
        if !self.force && self.is_boot_file(spot, removal) { Err(REFUSED) } else { Ok(()) }
    }

    /// Runs `change` with the guard open: the explorer, after the user confirmed.
    pub fn forced<T>(&mut self, change: impl FnOnce(&mut Files) -> T) -> T {
        let before = core::mem::replace(&mut self.force, true);
        let result = change(self);
        self.force = before;
        result
    }
}

/// Checks of the rule, for `selftest`.
pub fn selftest() -> bool {
    guarded("/EFI/BOOT/BOOTX64.EFI", false)
        && guarded("/efi/Microsoft/Boot/bootmgfw.efi", true)
        && guarded("/EFI", true)
        && guarded("/EFI/BOOT/BOOTX64.EFI. .", false)
        && guarded("/EFI./boot", true)
        && guarded("/EFI/BOOT/", true)
        && !guarded("/EFI/BOOT", false)
        && !guarded("/EFI/notes.txt", false)
        && guarded("/derpos.conf", true)
        && !guarded("/derpos.conf", false)
        && !guarded("/boot.ds", true)
        && !guarded("/efi.txt", true)
        && private("/derpos.users")
        && private("/firmware/r8169.accepted")
        && private("/FIRMWARE./r8169.accepted ")
        && firmware_folder("/Firmware. ")
        && firmware_folder("/firmware/")
        && !firmware_folder("/firmware/LICENSES")
        && !firmware_folder("/home/firmware")
        && private("/DERPOS.CONF. ")
        && !private("/derpos.users.bak")
        && !private("/home/derpos.conf")
}
