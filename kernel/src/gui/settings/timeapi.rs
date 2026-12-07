//! What the Date & Time page needs from the time backend (`clock::sync`, `settings`). Nothing here draws.

use crate::clock::{self, civil, local, sync};
use crate::settings;
use crate::sync::Lock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// Attempts of the synchronisation that `poll` has already reported; `NONE`: nothing was asked for.
static ASKED_AT: AtomicU32 = AtomicU32::new(NONE);
const NONE: u32 = u32::MAX;
/// Why a synchronisation could not even be started.
static REFUSED: Lock<Option<&'static str>> = Lock::new(None);

/// What the synchronisation did last.
pub struct SyncStatus {
    pub busy: bool,
    /// Local date and time of the last successful synchronisation.
    pub last_ok: Option<String>,
    pub error: Option<String>,
}

/// The time servers to choose from: the configured ones, then some well known ones.
pub fn servers() -> Vec<String> {
    let mut list = settings::time_servers();
    for known in clock::sntp::DEFAULT_SERVERS.iter().copied().chain(["time.cloudflare.com", "time.google.com"]) {
        if !list.iter().any(|s| s == known) {
            list.push(String::from(known));
        }
    }
    list
}

/// The place of the first configured server in `list`.
pub fn selected_server(list: &[String]) -> usize {
    let first = settings::time_servers().into_iter().next();
    first.and_then(|f| list.iter().position(|s| *s == f)).unwrap_or(0)
}

/// Makes `server` the one asked first; the others stay as fallbacks.
pub fn set_server(server: &str) {
    settings::update(|s| {
        s.time_servers.retain(|other| other != server);
        s.time_servers.insert(0, String::from(server));
        s.time_servers.truncate(clock::sntp::MAX_SERVERS);
    });
}

pub fn sync_status() -> SyncStatus {
    let status = sync::status();
    let last_ok = status.last_success_utc.map(|utc| {
        let (c, _) = local::local(utc);
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second)
    });
    let refused = REFUSED.lock().map(String::from);
    let error = refused.or_else(|| Some(status.last_error).filter(|e| !e.is_empty()));
    SyncStatus { busy: status.running, last_ok, error }
}

/// Asks the synchronisation thread for a round now (it never waits on the desktop's thread).
pub fn sync_now() {
    let attempts = sync::status().attempts;
    let refused = sync::sync_now().err();
    *REFUSED.lock() = refused;
    ASKED_AT.store(attempts, Ordering::Relaxed);
}

/// Says in one line what became of `sync_now`, once.
pub fn poll() -> Option<String> {
    let asked = ASKED_AT.load(Ordering::Relaxed);
    if asked == NONE {
        return None;
    }
    let refused = *REFUSED.lock();
    let status = sync::status();
    if refused.is_none() && (status.running || status.attempts == asked) {
        return None;
    }
    ASKED_AT.store(NONE, Ordering::Relaxed);
    Some(match refused {
        Some(why) => format!("failed: {why}"),
        None if status.last_error.is_empty() => format!("ok, the clock was {} s off", status.offset_ms / 1000),
        None => format!("failed: {}", status.last_error),
    })
}

/// "Set the time zone automatically": there is no location service, so no value.
pub fn auto_zone() -> Option<bool> {
    None
}

/// "Adjust for daylight saving time automatically" (changed with `tz dst`).
pub fn dst_auto() -> bool {
    settings::get().dst_auto
}

/// Switches the time zone. With the hardware clock in local time the clock is written again, so that the instant
/// stays the same.
pub fn set_zone(zone: usize) {
    let now = clock::now();
    settings::update(|s| s.zone = zone);
    if settings::get().rtc_local
        && let Some(t) = now
    {
        let _ = clock::set_time(t);
    }
}

/// Switches the hardware clock between UTC and local time without changing the instant.
pub fn set_rtc_local(local_time: bool) {
    let now = clock::now();
    settings::update(|s| s.rtc_local = local_time);
    if let Some(t) = now {
        let _ = clock::set_time(t);
    }
}

/// Writes the clock: `wall` is a time of the chosen zone.
pub fn set_clock(wall: &civil::Civil) -> Result<(), &'static str> {
    civil::to_unix(wall)
        .ok_or("that date does not exist")
        .map(|t| local::local_to_utc(clock::zones::get(local::zone_index()), t))
        .and_then(clock::set_time)
}
