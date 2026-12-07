//! What the Date & Time page needs from the time backend (time servers, synchronisation, automatic time zone and
//! daylight saving time). These are small stand-ins on top of `clock::sntp` and `settings`; when the backend of
//! the settings API grows (server list, status of the background synchronisation, `dst_auto`, `auto_zone`), only
//! this file changes. Nothing here draws.

use crate::clock::{self, civil, local};
use crate::settings;
use crate::sync::Lock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The answer of the SNTP task, taken by `poll`.
static ANSWER: Lock<Option<Result<i64, String>>> = Lock::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);
static SERVER: AtomicUsize = AtomicUsize::new(0);
static LAST_OK: Lock<Option<String>> = Lock::new(None);
static LAST_ERROR: Lock<Option<String>> = Lock::new(None);

/// What the synchronisation did last.
pub struct SyncStatus {
    pub busy: bool,
    /// Local date and time of the last successful synchronisation.
    pub last_ok: Option<String>,
    pub error: Option<String>,
}

/// The time servers to choose from.
pub fn servers() -> Vec<String> {
    [clock::sntp::DEFAULT_SERVER, "time.cloudflare.com", "time.google.com"].iter().map(|s| String::from(*s)).collect()
}

pub fn selected_server() -> usize {
    SERVER.load(Ordering::Relaxed).min(servers().len() - 1)
}

pub fn set_server(n: usize) {
    SERVER.store(n, Ordering::Relaxed);
}

pub fn sync_status() -> SyncStatus {
    SyncStatus { busy: BUSY.load(Ordering::Acquire), last_ok: LAST_OK.lock().clone(), error: LAST_ERROR.lock().clone() }
}

/// Starts one SNTP request on its own task (it waits for the network: never on the desktop's thread).
pub fn sync_now(server: &str) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    *ANSWER.lock() = None;
    let server = String::from(server);
    crate::task::spawn(move || {
        let answer = clock::sntp::query(&server);
        *ANSWER.lock() = Some(answer);
    });
}

/// Takes the answer of a synchronisation if it came, sets the clock and says what happened (one line).
pub fn poll() -> Option<String> {
    let answer = ANSWER.lock().take()?;
    BUSY.store(false, Ordering::Release);
    let result = answer.and_then(|utc| {
        let before = clock::now();
        clock::set_time(utc).map(|()| (utc, before.map_or(0, |b| utc - b))).map_err(String::from)
    });
    match result {
        Ok((utc, off)) => {
            let (c, _) = local::local(utc);
            *LAST_OK.lock() = Some(format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                c.year, c.month, c.day, c.hour, c.minute, c.second
            ));
            *LAST_ERROR.lock() = None;
            Some(format!("ok, the clock was {off} s off"))
        }
        Err(e) => {
            *LAST_ERROR.lock() = Some(e.clone());
            Some(format!("failed: {e}"))
        }
    }
}

/// "Set the time zone automatically": there is no location service, so no value.
pub fn auto_zone() -> Option<bool> {
    None
}

/// "Adjust for daylight saving time automatically": the zone table always follows its rules, so there is no
/// switch yet.
pub fn dst_auto() -> Option<bool> {
    None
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
