//! The DerpOS login: an optional gate in front of mounting, running programs, scripts, the desktop and the
//! network. Off while no account exists (`derpos.users` on the boot volume); once one exists it is on, also at
//! the next boot. `require` is called by the shell's one dispatcher (`policy::allow`) and by the desktop.
//! The design and its limits are in docs/security.md.

pub mod accounts;
pub mod duress;
pub mod hash;
pub mod persist;
pub mod policy;
pub mod prompt;
pub mod secret;
pub mod store;

use crate::console::CONSOLES;
use crate::cpu;
use crate::sync::Lock;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use store::{Account, Duress};

/// What a session is needed for. Today a session may do everything; the kinds are kept apart so that the rights
/// of a guest identity can be put behind them later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Right {
    Mount,
    Run,
    Script,
    Desktop,
    Files,
    Network,
    Config,
    Account,
    /// Recording sound (the microphone) and changing the volumes.
    Audio,
}

pub struct Refusal;

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("login required: login <name>")
    }
}

/// What the gate does at the moment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    /// No account: everything works as without a login.
    Open,
    /// At least one account: a session is needed.
    Closed,
    /// `derpos.users` exists but cannot be used: closed, and nobody can log in.
    Damaged,
}

struct State {
    accounts: Vec<Account>,
    /// The duress credentials, if they are set (`duress.rs`).
    duress: Option<Duress>,
    damaged: bool,
    /// Who is logged in on each text console: a login holds for its own console only.
    users: [Option<String>; CONSOLES],
    failures: u32,
    /// TSC value before which no attempt is checked.
    not_before: u64,
}

static STATE: Lock<State> = Lock::new(State {
    accounts: Vec::new(),
    duress: None,
    damaged: false,
    users: [const { None }; CONSOLES],
    failures: 0,
    not_before: 0,
});

impl State {
    /// Who is logged in on the caller's console.
    fn user(&self) -> &Option<String> {
        &self.users[(crate::console::home(crate::task::console()) as usize).min(CONSOLES - 1)]
    }

    fn user_mut(&mut self) -> &mut Option<String> {
        &mut self.users[(crate::console::home(crate::task::console()) as usize).min(CONSOLES - 1)]
    }
}

/// Who is logged in on each console (None: nobody), for `tty` and `who`.
pub fn users() -> [Option<String>; CONSOLES] {
    STATE.lock().users.clone()
}

pub fn gate() -> Gate {
    let s = STATE.lock();
    if s.damaged {
        Gate::Damaged
    } else if s.accounts.is_empty() {
        Gate::Open
    } else {
        Gate::Closed
    }
}

pub fn logged_in() -> Option<String> {
    STATE.lock().user().clone()
}

/// Is there a session, or is the gate open? What `require` checks.
pub fn require(_right: Right) -> Result<(), Refusal> {
    let s = STATE.lock();
    if s.user().is_some() || (!s.damaged && s.accounts.is_empty()) { Ok(()) } else { Err(Refusal) }
}

/// Does the desktop have to show the login screen?
pub fn needs_login() -> bool {
    require(Right::Desktop).is_err()
}

/// At startup: reads the store from the boot volume. Returns a line to print.
pub fn load_boot() -> Option<String> {
    // the lock keeps interrupts off: no disk access while it is held
    let loaded = persist::load();
    let mut s = STATE.lock();
    match loaded {
        persist::Loaded::Missing => None,
        persist::Loaded::Accounts(store) => {
            let count = store.accounts.len();
            s.accounts = store.accounts;
            s.duress = store.duress;
            (count > 0).then(|| alloc::format!("login: {count} account(s), login required (login <name>)"))
        }
        persist::Loaded::Damaged(why) => {
            s.damaged = true;
            Some(alloc::format!("login: {} is damaged ({why}): the system stays locked", store::FILE_NAME))
        }
    }
}

/// Why a login did not work.
#[derive(Debug, PartialEq, Eq)]
pub enum LoginError {
    /// Too many wrong tries: seconds to wait.
    Wait(u64),
    /// Wrong name or password (the same answer for both).
    Wrong,
    NoAccounts,
    Damaged,
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoginError::Wait(s) => write!(f, "too many wrong tries: wait {s} s"),
            LoginError::Wrong => f.write_str("wrong user name or password"),
            LoginError::NoAccounts => f.write_str("there is no account (user add <name>)"),
            LoginError::Damaged => write!(f, "{} is damaged, nobody can log in", store::FILE_NAME),
        }
    }
}

/// The wait after the `n`-th wrong try in a row, in seconds: 1, 2, 4, ... up to 30.
pub fn delay_seconds(failures: u32) -> u64 {
    1u64.checked_shl(failures.saturating_sub(1)).unwrap_or(30).min(30)
}

/// One try at a credential prompt of the login: the backoff, then `real` (the check of the real credential: one
/// hash, also for an unknown name), then, only if that failed, the duress check (one more hash, also when duress is
/// off). A duress credential wipes (`duress.rs`) and is answered as if there never was an account. The hashes run
/// outside the lock (it keeps interrupts off).
fn attempt(typed: &[u8], real: impl FnOnce() -> bool) -> Result<(), LoginError> {
    let now = {
        let s = STATE.lock();
        if s.damaged {
            return Err(LoginError::Damaged);
        }
        if s.accounts.is_empty() {
            return Err(LoginError::NoAccounts);
        }
        let now = cpu::rdtsc();
        if now < s.not_before {
            let seconds = (s.not_before - now).div_ceil(cpu::tsc_per_second().max(1));
            return Err(LoginError::Wait(seconds.max(1)));
        }
        now
    };
    if real() {
        let mut s = STATE.lock();
        s.failures = 0;
        s.not_before = 0;
        return Ok(());
    }
    if duress::check(typed) {
        return Err(LoginError::NoAccounts);
    }
    let mut s = STATE.lock();
    s.failures = s.failures.saturating_add(1);
    let delay = delay_seconds(s.failures).saturating_mul(cpu::tsc_per_second());
    s.not_before = now.saturating_add(delay);
    Err(LoginError::Wrong)
}

/// Logs in. A wrong try (also an unknown name) delays the next ones; the delay is for all names together.
pub fn login(name: &str, password: &secret::Secret) -> Result<(), LoginError> {
    attempt(password.as_bytes(), || {
        let account = STATE.lock().accounts.iter().find(|a| a.name == name).cloned();
        match &account {
            Some(a) => hash::matches(a, password.as_bytes()),
            None => {
                hash::waste(password.as_bytes());
                false
            }
        }
    })?;
    *STATE.lock().user_mut() = Some(String::from(name));
    crate::clipboard::set(String::new()); // what someone else copied is not the new user's to paste
    Ok(())
}

/// Checks the logged in user's password again (`passwd`, `duress`): the same backoff and duress check as `login`.
pub fn confirm(password: &secret::Secret) -> Result<(), LoginError> {
    attempt(password.as_bytes(), || accounts::current_password_is(password))
}

/// Ends the session. True if there was one.
pub fn logout() -> bool {
    let had = STATE.lock().user_mut().take().is_some();
    if had {
        crate::clipboard::set(String::new());
    }
    had
}

/// The login state in words, for `security` and `whoami`.
pub fn status_line() -> String {
    let s = STATE.lock();
    match (s.user(), s.damaged, s.accounts.len()) {
        (_, true, _) => alloc::format!("DerpOS login: ON, but {} is damaged: nobody can log in", store::FILE_NAME),
        (Some(user), _, n) => alloc::format!("DerpOS login: on ({n} account(s)), logged in as {user}"),
        (None, _, 0) => String::from("DerpOS login: off (no account; user add <name> turns it on)"),
        (None, _, n) => alloc::format!("DerpOS login: on ({n} account(s)), nobody is logged in"),
    }
}

/// Checks for `selftest`: the store parser, the command table and the backoff.
pub fn selftest() -> bool {
    store::selftest()
        && policy::selftest()
        && [1, 2, 3, 4, 5, 6, 7, 40, u32::MAX].map(delay_seconds) == [1, 2, 4, 8, 16, 30, 30, 30, 30]
}
