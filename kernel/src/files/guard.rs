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
//! Every way into the files goes through `Files`, so programs, the DOS machine and the editor meet the same guard,
//! and only the shell's `-f` and the explorer's confirmation (`forced`) open it, for one command.

use super::Files;
use crate::block::Result;

pub const REFUSED: &str =
    "a boot file of the volume the system started from: the system may not start any more (add -f to change it anyway)";

/// Would this change touch a boot file? `removal`: `path` is removed or renamed (a folder with all it holds).
pub fn guarded(path: &str, removal: bool) -> bool {
    // FAT and NTFS find a name with dots or spaces at its end as the name without them: compare it that way
    let parts: alloc::vec::Vec<&str> = path.split('/').map(|p| p.trim_end_matches(['.', ' '])).collect();
    let p = parts.join("/").trim_end_matches('/').to_ascii_lowercase();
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
        self.mounted_boot && guarded(&self.absolute(path), removal)
    }

    /// Refuses a change of a boot file unless `-f` or a confirmation opened the guard.
    pub(super) fn guard(&self, path: &str, removal: bool) -> Result<()> {
        if !self.force && self.is_guarded(path, removal) { Err(REFUSED) } else { Ok(()) }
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
}
