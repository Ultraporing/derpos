//! A compact built-in time zone table: IANA names with the current standard offset and one of a few
//! daylight saving rules. It is NOT the full tz database: no history (dates before the current rules are
//! computed with today's rules), no zones with irregular rules (Egypt, Morocco, Israel, Chile, Paraguay,
//! Lord Howe, ...), which are left out rather than shown wrong.

/// When a zone moves its clocks forward.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rule {
    /// No daylight saving time.
    None,
    /// European Union: last Sunday of March to last Sunday of October, 01:00 UTC.
    Eu,
    /// USA and Canada: second Sunday of March to first Sunday of November, 02:00 local.
    Us,
    /// Southern Australia: first Sunday of October to first Sunday of April, 02:00 local standard time.
    AuSouth,
    /// New Zealand: last Sunday of September to first Sunday of April, 02:00 local standard time.
    Nz,
}

#[derive(Clone, Copy)]
pub struct Zone {
    pub name: &'static str,
    /// Standard time, minutes east of UTC.
    pub minutes: i32,
    pub rule: Rule,
    /// Abbreviation in standard time and in daylight saving time.
    pub std: &'static str,
    pub dst: &'static str,
}

const fn z(name: &'static str, minutes: i32, rule: Rule, std: &'static str, dst: &'static str) -> Zone {
    Zone { name, minutes, rule, std, dst }
}

use Rule::{AuSouth, Eu, None as No, Nz, Us};

pub const ZONES: &[Zone] = &[
    z("UTC", 0, No, "UTC", ""),
    z("Europe/London", 0, Eu, "GMT", "BST"),
    z("Europe/Dublin", 0, Eu, "GMT", "IST"),
    z("Europe/Lisbon", 0, Eu, "WET", "WEST"),
    z("Atlantic/Reykjavik", 0, No, "GMT", ""),
    z("Atlantic/Azores", -60, Eu, "-01", "+00"),
    z("Europe/Berlin", 60, Eu, "CET", "CEST"),
    z("Europe/Paris", 60, Eu, "CET", "CEST"),
    z("Europe/Madrid", 60, Eu, "CET", "CEST"),
    z("Europe/Rome", 60, Eu, "CET", "CEST"),
    z("Europe/Amsterdam", 60, Eu, "CET", "CEST"),
    z("Europe/Brussels", 60, Eu, "CET", "CEST"),
    z("Europe/Vienna", 60, Eu, "CET", "CEST"),
    z("Europe/Zurich", 60, Eu, "CET", "CEST"),
    z("Europe/Stockholm", 60, Eu, "CET", "CEST"),
    z("Europe/Oslo", 60, Eu, "CET", "CEST"),
    z("Europe/Copenhagen", 60, Eu, "CET", "CEST"),
    z("Europe/Warsaw", 60, Eu, "CET", "CEST"),
    z("Europe/Prague", 60, Eu, "CET", "CEST"),
    z("Europe/Budapest", 60, Eu, "CET", "CEST"),
    z("Europe/Athens", 120, Eu, "EET", "EEST"),
    z("Europe/Helsinki", 120, Eu, "EET", "EEST"),
    z("Europe/Kyiv", 120, Eu, "EET", "EEST"),
    z("Europe/Bucharest", 120, Eu, "EET", "EEST"),
    z("Europe/Sofia", 120, Eu, "EET", "EEST"),
    z("Europe/Istanbul", 180, No, "+03", ""),
    z("Europe/Moscow", 180, No, "MSK", ""),
    z("Europe/Minsk", 180, No, "+03", ""),
    z("Africa/Lagos", 60, No, "WAT", ""),
    z("Africa/Johannesburg", 120, No, "SAST", ""),
    z("Africa/Nairobi", 180, No, "EAT", ""),
    z("Asia/Riyadh", 180, No, "+03", ""),
    z("Asia/Baghdad", 180, No, "+03", ""),
    z("Asia/Tehran", 210, No, "+0330", ""),
    z("Asia/Dubai", 240, No, "+04", ""),
    z("Asia/Kabul", 270, No, "+0430", ""),
    z("Asia/Karachi", 300, No, "PKT", ""),
    z("Asia/Tashkent", 300, No, "+05", ""),
    z("Asia/Kolkata", 330, No, "IST", ""),
    z("Asia/Colombo", 330, No, "+0530", ""),
    z("Asia/Kathmandu", 345, No, "+0545", ""),
    z("Asia/Dhaka", 360, No, "+06", ""),
    z("Asia/Yangon", 390, No, "+0630", ""),
    z("Asia/Bangkok", 420, No, "+07", ""),
    z("Asia/Jakarta", 420, No, "WIB", ""),
    z("Asia/Ho_Chi_Minh", 420, No, "+07", ""),
    z("Asia/Shanghai", 480, No, "CST", ""),
    z("Asia/Hong_Kong", 480, No, "HKT", ""),
    z("Asia/Singapore", 480, No, "+08", ""),
    z("Asia/Manila", 480, No, "PST", ""),
    z("Asia/Taipei", 480, No, "CST", ""),
    z("Australia/Perth", 480, No, "AWST", ""),
    z("Asia/Seoul", 540, No, "KST", ""),
    z("Asia/Tokyo", 540, No, "JST", ""),
    z("Australia/Adelaide", 570, AuSouth, "ACST", "ACDT"),
    z("Australia/Darwin", 570, No, "ACST", ""),
    z("Australia/Brisbane", 600, No, "AEST", ""),
    z("Australia/Sydney", 600, AuSouth, "AEST", "AEDT"),
    z("Australia/Melbourne", 600, AuSouth, "AEST", "AEDT"),
    z("Australia/Hobart", 600, AuSouth, "AEST", "AEDT"),
    z("Pacific/Fiji", 720, No, "+12", ""),
    z("Pacific/Auckland", 720, Nz, "NZST", "NZDT"),
    z("Pacific/Honolulu", -600, No, "HST", ""),
    z("America/Anchorage", -540, Us, "AKST", "AKDT"),
    z("America/Los_Angeles", -480, Us, "PST", "PDT"),
    z("America/Vancouver", -480, Us, "PST", "PDT"),
    z("America/Denver", -420, Us, "MST", "MDT"),
    z("America/Phoenix", -420, No, "MST", ""),
    z("America/Chicago", -360, Us, "CST", "CDT"),
    z("America/Mexico_City", -360, No, "CST", ""),
    z("America/New_York", -300, Us, "EST", "EDT"),
    z("America/Toronto", -300, Us, "EST", "EDT"),
    z("America/Bogota", -300, No, "-05", ""),
    z("America/Lima", -300, No, "-05", ""),
    z("America/Halifax", -240, Us, "AST", "ADT"),
    z("America/Caracas", -240, No, "-04", ""),
    z("America/St_Johns", -210, Us, "NST", "NDT"),
    z("America/Sao_Paulo", -180, No, "-03", ""),
    z("America/Argentina/Buenos_Aires", -180, No, "-03", ""),
    z("America/Montevideo", -180, No, "-03", ""),
];

/// Index of the zone UTC, the default.
pub const UTC: usize = 0;

/// The zone with this name (any case), or the one whose city is meant (`Berlin`) if only one fits.
pub fn find(query: &str) -> Option<usize> {
    let query = query.trim();
    if query.is_empty() || query.len() > 64 {
        return None;
    }
    if let Some(i) = ZONES.iter().position(|zone| zone.name.eq_ignore_ascii_case(query)) {
        return Some(i);
    }
    let city = |zone: &Zone| zone.name.rsplit('/').next().unwrap_or("").eq_ignore_ascii_case(&query.replace(' ', "_"));
    let mut matches = ZONES.iter().enumerate().filter(|(_, zone)| city(zone));
    match (matches.next(), matches.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

/// The label as Windows shows it in the time zone list: `(UTC+01:00) Berlin` (standard offset, the city).
pub fn label(zone: &Zone) -> alloc::string::String {
    let city = zone.name.rsplit('/').next().unwrap_or(zone.name).replace('_', " ");
    alloc::format!("(UTC{}) {city}", super::format::offset_text(zone.minutes as i64 * 60, true))
}

/// The zone table entry, UTC for an index that does not exist.
pub fn get(index: usize) -> &'static Zone {
    ZONES.get(index).unwrap_or(&ZONES[UTC])
}
