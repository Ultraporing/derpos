//! Setting the clock from time servers, by command and by itself.
//!
//! One background kernel thread (`start`, called once at boot) wakes every second without busy waiting. When
//! `settings.auto_time` is on, a network card has a link and the next try is due, it asks the servers in order
//! (`sntp`): first about two seconds after boot, then every hour; after a failure again after 64 s, doubling up
//! to 30 minutes (RFC 4330 asks for at least 64 s between requests to one server, so 30 s would be too fast).
//! Each server is asked at most once per 64 s; a server that answers `DENY` or `RSTR` is not asked again until
//! reboot. The RTC is stepped (written, as UTC) only when the offset is more than half a second; the RTC counts
//! whole seconds, so in practice that means about one second. Nothing is printed: the result is in `status()`.

use super::sntp;
use crate::{cpu, net, settings, task};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// Seconds between two requests to one server at least.
pub const MIN_INTERVAL_S: u64 = 64;
const REFRESH_S: u64 = 3600;
const MAX_BACKOFF_S: u64 = 1800;
/// A step is made when the clock is off by more than this.
pub const STEP_MS: i64 = 500;

/// What `status()` returns: everything the `ntp` command and the Settings dialog show.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// A request to the servers is in progress right now.
    pub running: bool,
    /// The clock (UTC, Unix seconds) at the last success.
    pub last_success_utc: Option<i64>,
    /// The server of the last success, and how far the clock was off then (server minus clock, ms).
    pub server: String,
    pub offset_ms: i64,
    /// Was the RTC set at the last success (offset above half a second)?
    pub stepped: bool,
    /// Why the last try failed; empty if the last try worked or there was none.
    pub last_error: String,
    /// The clock (UTC, Unix seconds) at the last try.
    pub last_attempt_utc: Option<i64>,
    pub attempts: u32,
    pub failures_in_a_row: u32,
    /// Seconds until the automatic sync tries again (0: as soon as possible); `None` if it is off or there is no link.
    pub next_in_s: Option<u64>,
}

struct State {
    status: Status,
    due_tick: u64,
    asked: Vec<(String, u64)>,
    denied: Vec<String>,
}

static STATE: crate::sync::Lock<State> = crate::sync::Lock::new(State {
    status: Status::default_const(),
    due_tick: 0,
    asked: Vec::new(),
    denied: Vec::new(),
});
static REQUEST: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicBool = AtomicBool::new(false);

impl Status {
    const fn default_const() -> Status {
        Status {
            running: false,
            last_success_utc: None,
            server: String::new(),
            offset_ms: 0,
            stepped: false,
            last_error: String::new(),
            last_attempt_utc: None,
            attempts: 0,
            failures_in_a_row: 0,
            next_in_s: None,
        }
    }
}

fn key() -> usize {
    &WAKE as *const AtomicBool as usize
}

/// The state of the time synchronisation.
pub fn status() -> Status {
    let (mut status, due) = {
        let state = STATE.lock();
        (state.status.clone(), state.due_tick)
    };
    status.running = RUNNING.load(Ordering::Relaxed) || REQUEST.load(Ordering::Relaxed);
    if settings::auto_time() && net::link_up() {
        status.next_in_s = Some(due.saturating_sub(cpu::ticks()) / cpu::TIMER_HZ);
    }
    status
}

/// Asks the background thread to synchronise now and returns at once; follow `status().running`. `Err` if a
/// synchronisation is already running or there is no network card. (Servers asked less than 64 s ago are
/// skipped: the outcome is in `status().last_error`.)
pub fn sync_now() -> Result<(), &'static str> {
    if RUNNING.load(Ordering::Relaxed) {
        return Err("a synchronisation is already running");
    }
    if !net::present() {
        return Err("no network card");
    }
    REQUEST.store(true, Ordering::Relaxed);
    task::wake(key());
    Ok(())
}

fn elapsed_text(seconds: u64) -> String {
    alloc::format!("{seconds} s")
}

/// One round over `servers`. `Ok` carries the server and the offset; `Err` the text for `last_error`.
fn round(servers: &[String], timeout_ms: u64, budget_s: u64, automatic: bool) -> Result<(String, i64, bool), String> {
    if !net::present() {
        return Err(String::from("no network card"));
    }
    if servers.is_empty() {
        return Err(String::from("no time servers are set (ntp server add <name>)"));
    }
    let begin = cpu::ticks();
    let mut errors = String::new();
    for server in servers {
        if (cpu::ticks() - begin) / cpu::TIMER_HZ > budget_s {
            errors += " (stopped: taking too long)";
            break;
        }
        if automatic && !settings::auto_time() {
            errors += "stopped: automatic time was switched off";
            break;
        }
        let now = cpu::ticks();
        let skip = {
            let mut state = STATE.lock();
            let denied = state.denied.contains(server);
            let recent = state.asked.iter().find(|(s, _)| s == server).map(|(_, t)| (now - t) / cpu::TIMER_HZ);
            match (denied, recent) {
                (true, _) => Some(String::from("refuses us (denied), not asked again until reboot")),
                (_, Some(age)) if age < MIN_INTERVAL_S => Some(alloc::format!(
                    "asked {} ago, at least {MIN_INTERVAL_S} s between requests",
                    elapsed_text(age)
                )),
                _ => {
                    state.asked.retain(|(s, _)| s != server);
                    if state.asked.len() >= 16 {
                        state.asked.remove(0);
                    }
                    state.asked.push((server.clone(), now));
                    None
                }
            }
        };
        if let Some(why) = skip {
            errors += &alloc::format!("{server}: {why}; ");
            continue;
        }
        match sntp::query(server, timeout_ms) {
            Ok(sample) => {
                let Some(local) = super::now() else { return Err(String::from("the clock does not work")) };
                let true_ms = sample.unix_ms + sample.rtt_ms / 2;
                let offset = true_ms - (local * 1000 + 500); // the RTC counts whole seconds: assume mid-second
                let step = offset.abs() > STEP_MS;
                if step {
                    super::set_time(true_ms.div_euclid(1000)).map_err(String::from)?;
                }
                return Ok((server.clone(), offset, step));
            }
            Err(refused) => {
                if refused.kiss.is_some_and(|c| c == *b"DENY" || c == *b"RSTR") {
                    let mut state = STATE.lock();
                    if state.denied.len() < 16 {
                        state.denied.push(server.clone());
                    }
                }
                errors += &alloc::format!("{server}: {}; ", sntp::describe(&refused));
            }
        }
    }
    Err(String::from(errors.trim_end_matches("; ").trim()))
}

fn record(result: &Result<(String, i64, bool), String>, now_tick: u64) {
    let utc = super::now(); // before the lock: reading the RTC takes a moment
    let mut state = STATE.lock();
    state.status.attempts += 1;
    state.status.last_attempt_utc = utc;
    match result {
        Ok((server, offset, stepped)) => {
            let s = &mut state.status;
            (s.last_success_utc, s.server, s.offset_ms, s.stepped) = (utc, server.clone(), *offset, *stepped);
            (s.last_error, s.failures_in_a_row) = (String::new(), 0);
            state.due_tick = now_tick + REFRESH_S * cpu::TIMER_HZ;
        }
        Err(text) => {
            state.status.last_error = text.chars().take(240).collect();
            state.status.failures_in_a_row += 1;
            let wait = (MIN_INTERVAL_S << (state.status.failures_in_a_row - 1).min(5)).min(MAX_BACKOFF_S);
            state.due_tick = now_tick + wait * cpu::TIMER_HZ;
        }
    }
}

/// Synchronises now in the calling thread (the `ntp sync` command): `server` only, or the list. The same rules
/// as the background thread (rate limit, sanity checks); the result is also in `status()`.
pub fn sync_blocking(server: Option<&str>) -> Result<(String, i64, bool), String> {
    if RUNNING.swap(true, Ordering::Acquire) {
        return Err(String::from("a synchronisation is already running"));
    }
    let list = match server {
        Some(one) => alloc::vec![String::from(one)],
        None => settings::time_servers(),
    };
    let result = round(&list, 3000, 20, false);
    record(&result, cpu::ticks());
    RUNNING.store(false, Ordering::Release);
    result
}

fn worker() {
    let mut was_auto = false;
    STATE.lock().due_tick = cpu::ticks() + 2 * cpu::TIMER_HZ;
    loop {
        task::wait(key(), cpu::TIMER_HZ);
        let auto = settings::auto_time();
        if auto && !was_auto {
            STATE.lock().due_tick = cpu::ticks();
        }
        was_auto = auto;
        let requested = REQUEST.load(Ordering::Relaxed);
        let due = STATE.lock().due_tick <= cpu::ticks();
        if !(requested || (auto && due && net::link_up())) || RUNNING.swap(true, Ordering::Acquire) {
            continue; // a request stays pending while `sync_blocking` runs
        }
        REQUEST.store(false, Ordering::Relaxed); // after RUNNING is set: `status().running` stays true
        let result = round(&settings::time_servers(), 1500, 20, !requested);
        record(&result, cpu::ticks());
        RUNNING.store(false, Ordering::Release);
    }
}

/// Starts the background thread (once). Call it after the settings are loaded.
pub fn start() {
    if !STARTED.swap(true, Ordering::Relaxed) {
        task::spawn(worker);
    }
}
