//! Adding, removing and changing accounts. Every change is written to the boot volume first and read back; the
//! running system changes only if that worked.

use super::persist;
use super::secret::Secret;
use super::store::{self, Account, MAX_ACCOUNTS};
use super::{STATE, hash};
use alloc::string::String;
use alloc::vec::Vec;

fn snapshot() -> Result<Vec<Account>, String> {
    let s = STATE.lock();
    if s.damaged {
        return Err(alloc::format!("{} is damaged; delete it from another system to start over", store::FILE_NAME));
    }
    Ok(s.accounts.clone())
}

fn commit(list: Vec<Account>) -> Result<(), String> {
    persist::save(&list)?;
    STATE.lock().accounts = list;
    Ok(())
}

pub fn names() -> Vec<String> {
    STATE.lock().accounts.iter().map(|a| a.name.clone()).collect()
}

pub fn add(name: &str, password: &Secret) -> Result<(), String> {
    if !store::valid_name(name) {
        return Err(alloc::format!("a user name has 1 to {} letters, digits, _ - or .", store::MAX_NAME));
    }
    let mut list = snapshot()?;
    if list.len() >= MAX_ACCOUNTS {
        return Err(alloc::format!("at most {MAX_ACCOUNTS} accounts"));
    }
    if list.iter().any(|a| a.name == name) {
        return Err(String::from("this user exists already"));
    }
    list.push(hash::new_account(name, password.as_bytes()));
    commit(list)
}

pub fn remove(name: &str) -> Result<(), String> {
    let mut list = snapshot()?;
    let before = list.len();
    list.retain(|a| a.name != name);
    if list.len() == before {
        return Err(String::from("no such user"));
    }
    commit(list)?;
    let mut s = STATE.lock();
    if s.user.as_deref() == Some(name) {
        s.user = None;
    }
    Ok(())
}

/// Is `password` the one of the logged in user?
pub fn current_password_is(password: &Secret) -> bool {
    let account = {
        let s = STATE.lock();
        s.user.as_ref().and_then(|u| s.accounts.iter().find(|a| &a.name == u).cloned())
    };
    account.is_some_and(|a| hash::matches(&a, password.as_bytes()))
}

/// A new password (and a fresh salt) for the logged in user.
pub fn change_password(password: &Secret) -> Result<(), String> {
    let Some(user) = super::logged_in() else { return Err(String::from("not logged in")) };
    let mut list = snapshot()?;
    let slot = list.iter_mut().find(|a| a.name == user).ok_or_else(|| String::from("no such user"))?;
    *slot = hash::new_account(&user, password.as_bytes());
    commit(list)
}
