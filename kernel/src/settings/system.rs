//! The system volume DSystem (#62, docs/install.md). The firmware can only start a program from FAT, so the EFI
//! system partition keeps the loader (`EFI/BOOT/BOOTX64.EFI`); settings, accounts, drivers, start scripts and user
//! data live on a DerpFS partition of the same disk: crash consistent (every write is one copy-on-write
//! transaction) and checked as a whole at every start.
//!
//! It is found by the kernel only, never by a name alone: a partition of the disk the system started from, with the
//! GPT type DerpFS and the name `DSystem` (GPT partition name or DerpFS label). A foreign stick cannot pose as it.
//! With none, everything stays on the boot partition (the layout of older installs). With a damaged one, or more
//! than one, the system starts from the boot partition **read-only**: its `derpos.conf` is read, nothing is saved
//! (no settings, no accounts) and the login stays closed, so damaging the disk cannot open it.

use super::boot::boot_partition;
use crate::part::{self, Volume};
use crate::sync::Lock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const NAME: &str = crate::files::names::SYSTEM_NAME;

/// What a write to a damaged system volume gets.
pub const DAMAGED: &str =
    "the system volume DSystem cannot be used (see the start messages), nothing is saved until it is repaired";

#[derive(Clone)]
pub enum State {
    /// No system volume: the boot partition holds everything.
    Absent,
    /// Checked and in use; with what the check found.
    Ready(Volume, String),
    /// There is one, but it cannot be used: its id and why.
    Damaged(String, &'static str),
}

static STATE: Lock<Option<State>> = Lock::new(None);

fn id(v: &Volume) -> String {
    format!("d{}p{}", v.disk, v.number)
}

/// A partition that claims to be the system volume.
fn candidate(v: &Volume) -> bool {
    v.kind == "DerpFS"
        && (v.gpt_name.as_deref().is_some_and(|n| n.trim_end_matches('\0').eq_ignore_ascii_case(NAME))
            || crate::derpfs::label(v).is_some_and(|l| l.eq_ignore_ascii_case(NAME)))
}

fn detect() -> Option<State> {
    let Some(boot) = boot_partition() else {
        // the firmware named a boot partition that is not found yet (a USB disk still coming up): ask again later
        return if crate::efi::BOOT_PART.lock().is_some() { None } else { Some(State::Absent) };
    };
    let found: Vec<Volume> =
        part::scan().into_iter().filter(|v| v.disk == boot.disk && v.number != boot.number && candidate(v)).collect();
    Some(match found.as_slice() {
        [] => State::Absent,
        [v] => match crate::derpfs::check(v) {
            Ok(Some(c)) => {
                let leaked = if c.leaked > 0 { format!(", {} blocks leaked", c.leaked) } else { String::new() };
                State::Ready(v.clone(), format!("{} tree nodes, {} blocks in use{leaked}", c.nodes, c.blocks))
            }
            Ok(_) => State::Damaged(id(v), "no valid DerpFS superblock"),
            Err(e) => State::Damaged(id(v), e),
        },
        [first, ..] => State::Damaged(id(first), "more than one DSystem partition on the boot disk"),
    })
}

/// The system volume, found and checked once (the check runs without a lock held). While the boot partition the
/// firmware named is not found yet, nothing is kept and the answer is `Absent` for now.
pub fn state() -> State {
    if let Some(s) = STATE.lock().clone() {
        return s;
    }
    match detect() {
        Some(s) => STATE.lock().get_or_insert(s).clone(),
        None => State::Absent,
    }
}

/// Looks for the system volume again, after `install --migrate` made one. True if it is in use now.
pub fn adopt() -> bool {
    let found = detect();
    let ready = matches!(found, Some(State::Ready(..)));
    *STATE.lock() = found;
    ready
}

/// Is `v` the system volume in use?
pub fn is_system(v: &Volume) -> bool {
    matches!(state(), State::Ready(s, _) if s.disk == v.disk && s.number == v.number && s.start() == v.start())
}

/// The system volume exists but cannot be used: the login stays closed and nothing is saved.
pub fn damaged() -> bool {
    matches!(state(), State::Damaged(..))
}

/// The message of the start, if there is a system volume.
pub fn report() -> Option<String> {
    match state() {
        State::Absent => None,
        State::Ready(v, found) => {
            let mut line = format!("system: {NAME} ({}) checked ({found}), mounted for settings and accounts", id(&v));
            if super::boot::esp_has_settings() {
                line += "; the derpos.conf on the boot partition is ignored";
            }
            Some(line)
        }
        State::Damaged(at, why) => Some(format!(
            "system: {NAME} ({at}) cannot be used: {why}. Started from the boot partition read-only: nothing is saved \
             and nobody can log in until it is repaired (derptool mkderpfs check, or reinstall)"
        )),
    }
}
