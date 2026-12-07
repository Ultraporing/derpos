//! `user add|list|del`, `passwd`, `login`, `logout`, `whoami`: the DerpOS login (see docs/security.md). Whether a
//! command may run at all is decided before it gets here (`session::policy`); these only do their work.

use crate::files::Files;
use crate::session::{self, LoginError, accounts, prompt, secret::Secret};
use crate::{println, script};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const MIN_LENGTH: usize = 4;

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

/// The saving of accounts needs the boot volume for itself.
fn boot_volume_free(files: &Files) -> bool {
    let free = files.mounted_name().is_none();
    if !free {
        fail("user: a volume is mounted; umount it first (the account file lives on the boot volume)");
    }
    free
}

/// Asks for a new password twice. `None` if the user gave up or the two differ.
fn new_password(files: &mut Files) -> Option<Box<Secret>> {
    let first = prompt::read("New password: ", files)?;
    if first.char_count() < MIN_LENGTH {
        fail(&alloc::format!("user: the password needs at least {MIN_LENGTH} characters"));
        return None;
    }
    let again = prompt::read("Again: ", files)?;
    if !first.same_as(&again) {
        fail("user: the two passwords differ");
        return None;
    }
    Some(first)
}

fn no_prompt() -> bool {
    let unavailable = prompt::unavailable();
    if unavailable {
        fail("passwords cannot be typed in a desktop terminal: use the text console (Ctrl+Alt+Q), or the login screen");
    }
    unavailable
}

pub fn user(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["add", name] => {
            if no_prompt() || !boot_volume_free(files) {
                return;
            }
            if !crate::session::store::valid_name(name) {
                return fail("user: a user name has 1 to 32 letters, digits, _ - or .");
            }
            let Some(password) = new_password(files) else { return };
            match accounts::add(name, &password) {
                Ok(()) => {
                    println!("user {name} added");
                    if session::logged_in().is_none() {
                        println!("the login is on now: `login {name}` before mount, run, gui and the like");
                    }
                }
                Err(e) => fail(&alloc::format!("user: not added: {e}")),
            }
        }
        ["list"] => accounts::names().iter().for_each(|n| println!("{n}")),
        ["del", name] => {
            if !boot_volume_free(files) {
                return;
            }
            match accounts::remove(name) {
                Ok(()) => println!("user {name} removed"),
                Err(e) => fail(&alloc::format!("user: {e}")),
            }
        }
        _ => fail("usage: user add <name> | user list | user del <name>"),
    }
}

pub fn passwd(files: &mut Files) {
    if no_prompt() || !boot_volume_free(files) {
        return;
    }
    let Some(old) = prompt::read("Current password: ", files) else { return };
    if !accounts::current_password_is(&old) {
        return fail("passwd: wrong password");
    }
    drop(old);
    let Some(new) = new_password(files) else { return };
    match accounts::change_password(&new) {
        Ok(()) => println!("password changed"),
        Err(e) => fail(&alloc::format!("passwd: not changed: {e}")),
    }
}

pub fn login(args: &str, files: &mut Files) {
    let name = args.trim();
    if session::gate() == session::Gate::Open {
        return fail("login: there is no account (user add <name>); everything is open");
    }
    if let Some(user) = session::logged_in() {
        return fail(&alloc::format!("login: {user} is logged in; logout first"));
    }
    if name.is_empty() {
        return fail("usage: login <name>");
    }
    if no_prompt() {
        return;
    }
    let Some(password) = prompt::read("Password: ", files) else { return };
    match session::login(name, &password) {
        Ok(()) => {
            println!("logged in as {name}");
            files.mount_at_start();
        }
        Err(e) => {
            fail(&alloc::format!("login: {e}"));
            if e == LoginError::Wrong {
                println!("(the next try is delayed)");
            }
        }
    }
}

/// Ends the session: its programs and their windows end, and the volume opened for it is let go.
pub fn logout(files: &mut Files) {
    if session::gate() == session::Gate::Open {
        return fail("logout: there is no login");
    }
    crate::process::end_all_jobs();
    if let Err(e) = files.lock() {
        println!("logout: could not write back the volume: {e}");
    }
    if session::logout() {
        println!("logged out");
    } else {
        println!("nobody is logged in");
    }
}

pub fn whoami() {
    match (session::logged_in(), session::gate()) {
        (Some(user), _) => println!("{user}"),
        (None, session::Gate::Open) => println!("no login: the system is open (user add <name>)"),
        (None, _) => println!("not logged in"),
    }
}
