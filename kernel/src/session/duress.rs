//! Duress credentials (issue #44, after GrapheneOS): an opt-in duress PIN and duress password. Typed at any place
//! where DerpOS asks for a credential (text login, the desktop's login screen, `passwd`, `duress`, `unlock`), and
//! only after the real credential was checked and did not match, either one wipes DerpOS's own secrets:
//!
//! - at once, in memory: the accounts and the duress hashes (zeroed), the session, the backoff, the command history;
//! - right after, from the shell or the desktop loop (`finish`): all programs end, the mounted volume is let go and
//!   every unlocked LUKS volume is forgotten (its keys are zeroed as they are dropped), `derpos.users` and
//!   `derpos.conf` are overwritten in place and removed, the settings go back to their defaults.
//!
//! No disk is written raw or formatted, no foreign volume is touched. Nothing waits for input during the wipe, so
//! it cannot be interrupted, and no system call leads here: only the kernel's own prompts call `check`. The check
//! does exactly one hash whether duress is set or not, so a wrong credential takes the same time either way.

use super::secret::{Secret, wipe};
use super::{STATE, hash, persist, store};
use crate::files::Files;
use core::sync::atomic::{AtomicBool, Ordering};

/// The PIN: 4 to 16 digits.
pub const MIN_PIN: usize = 4;
pub const MAX_PIN: usize = 16;

/// The in-memory part of a wipe is done and the rest (programs, volumes, files) is still to do.
static PENDING: AtomicBool = AtomicBool::new(false);

pub fn pending() -> bool {
    PENDING.load(Ordering::Acquire)
}

/// Are duress credentials set? (Only for the logged in user's `duress` command: not shown anywhere else.)
pub fn enabled() -> bool {
    STATE.lock().duress.is_some()
}

/// A valid duress PIN: digits only, 4 to 16 of them.
pub fn valid_pin(pin: &Secret) -> bool {
    (MIN_PIN..=MAX_PIN).contains(&pin.as_bytes().len()) && pin.as_bytes().iter().all(u8::is_ascii_digit)
}

/// Called by every credential prompt after the real check failed. One hash: the duress hashes when they are set, a
/// hash of the same cost otherwise. True if `typed` was a duress credential: the secrets in memory are gone then,
/// and the caller must call `finish` (the shell and the desktop do it too, in case one does not).
pub fn check(typed: &[u8]) -> bool {
    let config = STATE.lock().duress.clone();
    let hit = match &config {
        Some(d) => hash::matches_duress(d, typed),
        None => {
            hash::waste(typed);
            false
        }
    };
    if hit {
        wipe_memory();
    }
    hit
}

/// Is `password` one of the duress credentials? For `passwd` and `user add`: a real password must not be one.
pub fn collides(password: &Secret) -> bool {
    let config = STATE.lock().duress.clone();
    config.is_some_and(|d| hash::matches_duress(&d, password.as_bytes()))
}

fn wipe_memory() {
    PENDING.store(true, Ordering::Release);
    {
        let mut s = STATE.lock();
        for account in s.accounts.iter_mut() {
            wipe(&mut account.salt);
            wipe(&mut account.hash);
        }
        if let Some(d) = s.duress.as_mut() {
            wipe(&mut d.salt);
            wipe(&mut d.pin);
            wipe(&mut d.password);
        }
        s.accounts.clear();
        s.duress = None;
        s.user = None;
        s.damaged = false;
        s.failures = 0;
        s.not_before = 0;
    }
    crate::shell::forget_history();
    crate::process::end_all_jobs();
}

/// The rest of a wipe, if one is pending. Returns true if it ran. Prints nothing of its own and reads no input.
pub fn finish(files: &mut Files) -> bool {
    if !PENDING.swap(false, Ordering::AcqRel) {
        return false;
    }
    crate::process::end_all_jobs();
    files.forget_all();
    // the store first: it is what keeps the accounts at the next start
    persist::scrub(store::FILE_NAME);
    persist::scrub(crate::settings::store::FILE_NAME);
    crate::settings::reset();
    crate::shell::forget_history();
    // keys typed during the wipe (Ctrl+C and the like) go nowhere
    while crate::input::next_char(crate::input::Target::CONSOLE).is_some() {}
    while crate::input::next_char(crate::input::Target::DESKTOP).is_some() {}
    crate::console::CONSOLE.lock().clear();
    // a script that asked for the credential stops here
    crate::script::fail();
    true
}

/// Sets new duress credentials. The caller has checked the account password and that neither credential is that
/// password; here they are checked against each other.
pub fn set(pin: &Secret, password: &Secret) -> Result<(), alloc::string::String> {
    if !valid_pin(pin) {
        return Err(alloc::format!("the duress PIN has {MIN_PIN} to {MAX_PIN} digits"));
    }
    if pin.same_as(password) {
        return Err(alloc::string::String::from("the duress PIN and the duress password must differ"));
    }
    super::accounts::set_duress(Some(hash::new_duress(pin.as_bytes(), password.as_bytes())))
}

pub fn off() -> Result<(), alloc::string::String> {
    super::accounts::set_duress(None)
}
