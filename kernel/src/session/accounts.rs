//! Adding, removing and changing accounts. Every change is written to the boot volume first and read back; the
//! running system changes only if that worked.

use super::persist;
use super::secret::Secret;
use super::store::{self, Account, Duress, MAX_ACCOUNTS, Store};
use super::{STATE, hash};
use alloc::string::String;
use alloc::vec::Vec;

fn snapshot() -> Result<Store, String> {
    let s = STATE.lock();
    if s.damaged {
        return Err(alloc::format!("{} is damaged; delete it from another system to start over", store::FILE_NAME));
    }
    Ok(Store { accounts: s.accounts.clone(), duress: s.duress.clone() })
}

fn commit(mut new: Store) -> Result<(), String> {
    // duress credentials belong to the accounts: without any account they go too
    if new.accounts.is_empty() {
        new.duress = None;
    }
    persist::save(&new)?;
    let mut s = STATE.lock();
    s.accounts = new.accounts;
    s.duress = new.duress;
    Ok(())
}

pub fn names() -> Vec<String> {
    STATE.lock().accounts.iter().map(|a| a.name.clone()).collect()
}

pub fn add(name: &str, password: &Secret) -> Result<(), String> {
    if !store::valid_name(name) {
        return Err(alloc::format!("a user name has 1 to {} letters, digits, _ - or .", store::MAX_NAME));
    }
    let mut new = snapshot()?;
    if new.accounts.len() >= MAX_ACCOUNTS {
        return Err(alloc::format!("at most {MAX_ACCOUNTS} accounts"));
    }
    if new.accounts.iter().any(|a| a.name == name) {
        return Err(String::from("this user exists already"));
    }
    new.accounts.push(hash::new_account(name, password.as_bytes()));
    commit(new)
}

pub fn remove(name: &str) -> Result<(), String> {
    let mut new = snapshot()?;
    let before = new.accounts.len();
    new.accounts.retain(|a| a.name != name);
    if new.accounts.len() == before {
        return Err(String::from("no such user"));
    }
    commit(new)?;
    let mut s = STATE.lock();
    for user in s.users.iter_mut().filter(|u| u.as_deref() == Some(name)) {
        *user = None; // a removed account is logged out on every console
    }
    Ok(())
}

/// The logged in user's account.
fn current() -> Option<Account> {
    let s = STATE.lock();
    s.user().as_ref().and_then(|u| s.accounts.iter().find(|a| &a.name == u).cloned())
}

/// Is `password` the one of the logged in user? One hash (also without an account, so the time is the same).
pub fn current_password_is(password: &Secret) -> bool {
    match current() {
        Some(a) => hash::matches(&a, password.as_bytes()),
        None => {
            hash::waste(password.as_bytes());
            false
        }
    }
}

/// A new password (and a fresh salt) for the logged in user.
pub fn change_password(password: &Secret) -> Result<(), String> {
    let Some(user) = super::logged_in() else { return Err(String::from("not logged in")) };
    let mut new = snapshot()?;
    let slot = new.accounts.iter_mut().find(|a| a.name == user).ok_or_else(|| String::from("no such user"))?;
    *slot = hash::new_account(&user, password.as_bytes());
    commit(new)
}

/// Sets or removes the duress credentials (needs a logged in user; `duress.rs` checks the rest).
pub fn set_duress(duress: Option<Duress>) -> Result<(), String> {
    if super::logged_in().is_none() {
        return Err(String::from("not logged in"));
    }
    let mut new = snapshot()?;
    new.duress = duress;
    commit(new)
}
