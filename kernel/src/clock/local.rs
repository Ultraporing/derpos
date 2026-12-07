//! Local time: the chosen zone, daylight saving time and the conversion from and to UTC.

use super::civil::{self, Civil};
use super::zones::{self, Rule, Zone};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static ZONE: AtomicUsize = AtomicUsize::new(zones::UTC);
static RTC_IS_LOCAL: AtomicBool = AtomicBool::new(false);
static DST_AUTO: AtomicBool = AtomicBool::new(true);

/// The offset of a zone at one instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offset {
    /// Seconds east of UTC.
    pub seconds: i64,
    pub dst: bool,
    pub abbreviation: &'static str,
}

/// The instants (UTC) at which daylight saving time starts and ends in `year` of a zone with `std` seconds.
fn transitions(rule: Rule, year: i64, std: i64) -> (i64, i64) {
    let day = |month, week| civil::nth_weekday(year, month, week, 0) * 86400;
    match rule {
        Rule::None => (0, 0),
        Rule::Eu => (day(3, 5) + 3600, day(10, 5) + 3600),
        Rule::Us => (day(3, 2) + 7200 - std, day(11, 1) + 7200 - (std + 3600)),
        Rule::AuSouth => (day(10, 1) + 7200 - std, day(4, 1) + 10800 - (std + 3600)),
        Rule::Nz => (day(9, 5) + 7200 - std, day(4, 1) + 10800 - (std + 3600)),
    }
}

/// Is daylight saving time in force in `zone` at the instant `utc`? (Not at all if `dst_auto()` is off.)
pub fn is_dst(zone: &Zone, utc: i64) -> bool {
    is_dst_with(zone, utc, dst_auto())
}

/// The same with an explicit switch (pure, for tests).
pub fn is_dst_with(zone: &Zone, utc: i64, dst_auto: bool) -> bool {
    if !dst_auto {
        return false;
    }
    let std = zone.minutes as i64 * 60;
    if zone.rule == Rule::None {
        return false;
    }
    let year = civil::from_unix(utc.saturating_add(std)).year;
    let (start, end) = transitions(zone.rule, year, std);
    match zone.rule {
        Rule::AuSouth | Rule::Nz => utc >= start || utc < end, // summer around New Year
        _ => utc >= start && utc < end,
    }
}

/// The offset of `zone` at the instant `utc`.
pub fn offset_at(zone: &Zone, utc: i64) -> Offset {
    let dst = is_dst(zone, utc);
    let seconds = zone.minutes as i64 * 60 + if dst { 3600 } else { 0 };
    Offset { seconds, dst, abbreviation: if dst { zone.dst } else { zone.std } }
}

/// The instant (UTC) at which a wall clock in `zone` shows `local`. In the hour that does not exist (spring
/// forward) the standard offset is used; in the hour that happens twice (fall back) the first one.
pub fn local_to_utc(zone: &Zone, local: i64) -> i64 {
    let std = zone.minutes as i64 * 60;
    let summer = local - std - 3600;
    if is_dst(zone, summer) {
        return summer;
    }
    local - std
}

/// The zone chosen for local time (an index into the zone table).
pub fn zone_index() -> usize {
    ZONE.load(Ordering::Relaxed)
}

pub fn set_zone(index: usize) -> bool {
    if index >= zones::ZONES.len() {
        return false;
    }
    ZONE.store(index, Ordering::Relaxed);
    true
}

/// Does the zone follow its daylight saving rule? Off: the standard offset is used all year.
pub fn dst_auto() -> bool {
    DST_AUTO.load(Ordering::Relaxed)
}

pub fn set_dst_auto(on: bool) {
    DST_AUTO.store(on, Ordering::Relaxed);
}

/// Does the hardware clock keep local time (as Windows does) instead of UTC (as Linux does)?
pub fn rtc_is_local() -> bool {
    RTC_IS_LOCAL.load(Ordering::Relaxed)
}

pub fn set_rtc_local(local: bool) {
    RTC_IS_LOCAL.store(local, Ordering::Relaxed);
}

/// Local time of an instant in the chosen zone: the wall clock and the offset.
pub fn local(utc: i64) -> (Civil, Offset) {
    let offset = offset_at(zones::get(zone_index()), utc);
    (civil::from_unix(utc.saturating_add(offset.seconds)), offset)
}

/// Current local time, or `None` if the clock does not work.
pub fn local_time() -> Option<(Civil, Offset)> {
    super::now().map(local)
}
