//! `user add|list|del`, `passwd`, `login`, `logout`, `whoami`: the DerpOS login (see docs/security.md). Whether a
//! command may run at all is decided before it gets here (`session::policy`); these only do their work.

use crate::files::Files;
use crate::session::{self, LoginError, accounts, prompt, secret::Secret};
use crate::{println, script};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const MIN_LENGTH: usize = 4;

pub(super) fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

/// The saving of accounts needs the boot volume for itself.
pub(super) fn boot_volume_free(files: &Files) -> bool {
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

pub(super) fn no_prompt() -> bool {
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

/// Asks for the logged in user's password and checks it like a login (backoff, duress). True if it was right.
pub fn confirm(command: &str, prompt_text: &str, files: &mut Files) -> bool {
    let Some(typed) = prompt::read(prompt_text, files) else { return false };
    let result = session::confirm(&typed);
    drop(typed);
    session::duress::finish(files);
    match result {
        Ok(()) => true,
        Err(LoginError::Wrong) => {
            fail(&alloc::format!("{command}: wrong password"));
            false
        }
        Err(e) => {
            fail(&alloc::format!("{command}: {e}"));
            false
        }
    }
}

pub fn passwd(files: &mut Files) {
    if no_prompt() || !boot_volume_free(files) {
        return;
    }
    if !confirm("passwd", "Current password: ", files) {
        return;
    }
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
    let result = session::login(name, &password);
    drop(password);
    session::duress::finish(files);
    match result {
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
    if crate::shell::in_mux_pane() {
        return fail("logout: this is a mux pane: detach (Ctrl+B d), then logout on the console");
    }
    crate::shell::end_mux(); // the panes' shells end and let their volumes and keys go
    crate::process::end_console_jobs();
    if let Err(e) = files.lock() {
        // the keys of unlocked volumes must go whatever happens to the write-back: the next user could read them
        println!(
            "logout: could not write back the volume: {e} (the volumes are let go and their keys forgotten anyway)"
        );
        files.forget_all();
    }
    crate::vars::forget_all(); // what the session set stays with the session
    if session::logout() {
        // what the user typed and saw (a password in a command line, a file's contents) must not be one key away
        crate::shell::forget_history();
        crate::console::wipe();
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
