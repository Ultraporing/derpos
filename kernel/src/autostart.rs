//! Autostart scripts (docs/autostart.md): `boot.ds` runs after the start before the first prompt, `terminal.ds`
//! whenever a terminal opens (the text console and every desktop terminal window), `gui.ds` when the desktop
//! starts. They are read once from the root of the volume with `derpos.conf` (DSystem or the boot partition), and
//! never from a user volume.
//! A script runs like a typed `ds` line: every command goes through the session's gate, a failure is
//! reported and the start goes on, the step limit (`Autostart.Limit`) and Ctrl+C stop it, `Autostart.Enabled = no`
//! skips all of them, and a script cannot start autostart again.

use crate::files::Files;
use crate::fs::Kind;
use crate::script::{self, Options};
use crate::sync::Lock;
use crate::{efi, println, settings};
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};

/// Larger files are not read at all.
pub const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Boot = 0,
    Terminal = 1,
    Gui = 2,
}

pub(crate) const NAMES: [&str; 3] = ["boot.ds", "terminal.ds", "gui.ds"];

static TEXTS: Lock<[Option<String>; 3]> = Lock::new([None, None, None]);
/// An autostart script is running: nothing started by it starts autostart again.
static RUNNING: AtomicBool = AtomicBool::new(false);

fn path(name: &str) -> String {
    alloc::format!("/{name}")
}

/// Reads the three files from the boot partition (read only, once). The settings must be loaded already.
pub fn load() {
    let enabled = settings::autostart().0;
    // the firmware must have named the volume (or DSystem is there): a guessed FAT32 volume with an /EFI folder may be
    // a foreign stick, and nothing runs automatically from a foreign disk
    let known = matches!(settings::system::state(), settings::system::State::Ready(..))
        || crate::efi::BOOT_PART.lock().is_some();
    if !known {
        println!("autostart: the boot partition is not known, no script runs");
        return;
    }
    let Ok((mut fs, _)) = settings::boot::boot_volume(false) else { return };
    if !enabled {
        if NAMES.iter().any(|n| fs.stat(&path(n)).is_ok()) {
            println!("autostart: off (Autostart.Enabled = no), no script runs");
        }
        return;
    }
    let mut texts: [Option<String>; 3] = [None, None, None];
    for (slot, name) in texts.iter_mut().zip(NAMES) {
        let Ok(entry) = fs.stat(&path(name)) else { continue };
        if !matches!(entry.kind, Kind::File) {
            continue;
        }
        if entry.size > MAX_BYTES {
            println!("autostart: {name} is larger than {} KiB, not used", MAX_BYTES / 1024);
            continue;
        }
        if let Ok(data) = fs.read_file(&path(name)) {
            if data.len() as u64 <= MAX_BYTES {
                *slot = Some(String::from_utf8_lossy(&data).into_owned());
            }
        }
    }
    *TEXTS.lock() = texts;
}

/// Is there a script of this kind to run now?
pub fn wanted(which: Which) -> bool {
    settings::autostart().0 && !RUNNING.load(Ordering::Relaxed) && TEXTS.lock()[which as usize].is_some()
}

/// Does an autostart script run now (the desktop terminals wait for `gui.ds` before they run `terminal.ds`)?
pub fn busy() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Runs the script if there is one. Errors are printed, never returned: the caller goes on either way.
pub fn run(which: Which, runtime: &efi::RuntimeServices, files: &mut Files) {
    let (enabled, limit) = settings::autostart();
    let text = TEXTS.lock()[which as usize].clone();
    let Some(text) = text.filter(|_| enabled) else { return };
    if RUNNING.swap(true, Ordering::Relaxed) {
        return;
    }
    let name = NAMES[which as usize];
    let options = Options { echo: false, limit, label: "autostart" };
    let status = script::run_text(name, &text, &[], options, runtime, files);
    if status != 0 {
        println!("autostart: {name} ended with status {status}, the system starts anyway");
    }
    RUNNING.store(false, Ordering::Relaxed);
}
