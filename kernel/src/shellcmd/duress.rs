//! `duress`, `duress set`, `duress off`: the opt-in duress credentials (see `session/duress.rs` and
//! docs/security.md). Setting them needs the account password, then a duress PIN and a duress password, each typed
//! twice; neither may be the account password, and they must differ from each other.

use super::user::{MIN_LENGTH, boot_volume_free, fail, no_prompt};
use crate::files::Files;
use crate::println;
use crate::session::{self, LoginError, duress, prompt, secret::Secret};
use alloc::boxed::Box;

/// Asks twice; `None` if the user gave up or the two differ.
fn twice(first: &str, files: &mut Files) -> Option<Box<Secret>> {
    let one = prompt::read(first, files)?;
    let two = prompt::read("Again: ", files)?;
    if !one.same_as(&two) {
        fail("duress: the two entries differ");
        return None;
    }
    Some(one)
}

/// The account password, checked like a login (backoff, and itself a place where a duress credential works).
fn account_password(files: &mut Files) -> Option<Box<Secret>> {
    let typed = prompt::read("Account password: ", files)?;
    let result = session::confirm(&typed);
    if duress::finish(files) {
        drop(typed);
        fail(&alloc::format!("duress: {}", LoginError::NoAccounts));
        return None;
    }
    match result {
        Ok(()) => Some(typed),
        Err(LoginError::Wrong) => {
            fail("duress: wrong password");
            None
        }
        Err(e) => {
            fail(&alloc::format!("duress: {e}"));
            None
        }
    }
}

fn set(files: &mut Files) {
    let Some(account) = account_password(files) else { return };
    let (min, max) = (duress::MIN_PIN, duress::MAX_PIN);
    println!("The duress PIN ({min} to {max} digits) and the duress password: typing either one where DerpOS asks for");
    println!("a password or passphrase wipes the accounts, the settings and all unlocked keys, without asking.");
    let Some(pin) = twice("Duress PIN: ", files) else { return };
    if !duress::valid_pin(&pin) {
        return fail(&alloc::format!("duress: the PIN has {} to {} digits", duress::MIN_PIN, duress::MAX_PIN));
    }
    let Some(password) = twice("Duress password: ", files) else { return };
    if password.char_count() < MIN_LENGTH {
        return fail(&alloc::format!("duress: the duress password needs at least {MIN_LENGTH} characters"));
    }
    if pin.same_as(&account) || password.same_as(&account) {
        return fail("duress: a duress credential must not be the account password");
    }
    drop(account);
    match duress::set(&pin, &password) {
        Ok(()) => println!("duress credentials set"),
        Err(e) => fail(&alloc::format!("duress: not set: {e}")),
    }
}

fn off(files: &mut Files) {
    if account_password(files).is_none() {
        return;
    }
    match duress::off() {
        Ok(()) => println!("duress credentials removed"),
        Err(e) => fail(&alloc::format!("duress: not removed: {e}")),
    }
}

pub fn duress(args: &str, files: &mut Files) {
    match args.trim() {
        "" => println!("duress: {}", if duress::enabled() { "on" } else { "off" }),
        "set" | "off" if session::logged_in().is_none() => fail("duress: log in first"),
        "set" | "off" if no_prompt() || !boot_volume_free(files) => {}
        "set" => set(files),
        "off" => off(files),
        _ => fail("usage: duress [set | off]"),
    }
}
