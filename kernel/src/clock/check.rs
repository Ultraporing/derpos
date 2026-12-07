//! Self tests with instants known from other sources (not computed by the code under test).

use super::civil::{self, Civil};
use super::local::{is_dst, offset_at};
use super::zones;
use alloc::vec::Vec;

fn civil_at(t: i64) -> (i64, u32, u32, u32, u32, u32) {
    let c = civil::from_unix(t);
    (c.year, c.month, c.day, c.hour, c.minute, c.second)
}

fn conversions() -> bool {
    let known: [(i64, (i64, u32, u32, u32, u32, u32)); 8] = [
        (0, (1970, 1, 1, 0, 0, 0)),
        (951_782_400, (2000, 2, 29, 0, 0, 0)),
        (1_000_000_000, (2001, 9, 9, 1, 46, 40)),
        (1_700_000_000, (2023, 11, 14, 22, 13, 20)),
        (1_709_164_800, (2024, 2, 29, 0, 0, 0)),
        (2_147_483_648, (2038, 1, 19, 3, 14, 8)),
        (4_107_542_400, (2100, 3, 1, 0, 0, 0)),
        (4_294_967_296, (2106, 2, 7, 6, 28, 16)),
    ];
    let known_ok = known.iter().all(|&(t, parts)| {
        let c = Civil { year: parts.0, month: parts.1, day: parts.2, hour: parts.3, minute: parts.4, second: parts.5 };
        civil_at(t) == parts && civil::to_unix(&c) == Some(t)
    });
    // every day of 1970..2200 survives the round trip, and the weekday advances by one
    let days_ok = (0..230 * 366).all(|d| {
        let (y, m, day) = civil::civil_from_days(d);
        civil::days_from_civil(y, m, day) == Some(d)
            && civil::weekday_of_days(d + 1) == (civil::weekday_of_days(d) + 1) % 7
    });
    let invalid = [(2023, 2, 29), (2024, 2, 30), (2024, 13, 1), (2024, 0, 1), (1969, 12, 31), (2024, 4, 31)];
    let invalid_ok = invalid.iter().all(|&(y, m, d)| civil::days_from_civil(y, m, d).is_none());
    let leap_ok = civil::is_leap(2000) && !civil::is_leap(2100) && civil::is_leap(2024) && !civil::is_leap(2023);
    // 2000-01-01 was a Saturday, 1970-01-01 a Thursday
    let weekday_ok = civil::weekday_of_days(10957) == 6 && civil::weekday_of_days(0) == 4;
    // huge values must not panic
    let huge_ok =
        civil::from_unix(i64::MAX).year > 0 && civil::from_unix(i64::MIN).year < 0 && civil::civil(u64::MAX).0 > 0;
    known_ok && days_ok && invalid_ok && leap_ok && weekday_ok && huge_ok
}

fn zone(name: &str) -> &'static zones::Zone {
    zones::get(zones::find(name).unwrap_or(zones::UTC))
}

fn daylight_saving() -> bool {
    let berlin = zone("Europe/Berlin");
    let new_york = zone("America/New_York");
    let sydney = zone("Australia/Sydney");
    // (zone, instant just before a change, expected before, expected after): hand-computed UTC instants
    let edges = [
        (berlin, 1_711_846_800, false),   // 2024-03-31 01:00 UTC: CET -> CEST
        (berlin, 1_729_990_800, true),    // 2024-10-27 01:00 UTC: CEST -> CET
        (new_york, 1_710_054_000, false), // 2024-03-10 07:00 UTC: 02:00 EST -> EDT
        (new_york, 1_730_613_600, true),  // 2024-11-03 06:00 UTC: 02:00 EDT -> EST
        (sydney, 1_728_144_000, false),   // 2024-10-05 16:00 UTC: 02:00 AEST -> AEDT
        (sydney, 1_712_419_200, true),    // 2024-04-06 16:00 UTC: 03:00 AEDT -> AEST
    ];
    let edges_ok = edges.iter().all(|&(z, at, before)| is_dst(z, at - 1) == before && is_dst(z, at) != before);
    let seasons_ok = is_dst(sydney, 1_704_067_200)
        && !is_dst(sydney, 1_719_792_000)
        && is_dst(zone("Pacific/Auckland"), 1_704_067_200)
        && !is_dst(zone("Asia/Kolkata"), 1_719_792_000)
        && !is_dst(zone("UTC"), 1_719_792_000);
    let offsets_ok = offset_at(berlin, 1_719_792_000).seconds == 7200
        && offset_at(berlin, 1_704_067_200).seconds == 3600
        && offset_at(zone("Asia/Kolkata"), 0).seconds == 19800
        && offset_at(zone("Asia/Kathmandu"), 0).seconds == 20700
        && offset_at(new_york, 1_719_792_000).abbreviation == "EDT";
    // wall clock to instant and back, also next to the changes
    let back_ok = [1_711_846_700, 1_711_846_900, 1_729_990_700, 1_729_991_000, 1_704_067_200].iter().all(|&t| {
        let wall = t + offset_at(berlin, t).seconds;
        super::local::local_to_utc(berlin, wall) == t || (t > 1_729_990_000 && t < 1_729_994_000) // the hour that happens twice
    });
    edges_ok && seasons_ok && offsets_ok && back_ok
}

fn tables_and_format() -> bool {
    let unique = zones::ZONES.iter().enumerate().all(|(i, a)| zones::ZONES[i + 1..].iter().all(|b| a.name != b.name));
    let find_ok = zones::find("berlin") == zones::find("Europe/Berlin") && zones::find("Nowhere").is_none();
    let (c, offset) = (civil::from_unix(1_000_000_000), offset_at(zone("UTC"), 1_000_000_000));
    let text = super::format::format("%F %T %a %b %j %p %I %Z %z %s %% %q", &c, &offset, 1_000_000_000);
    // an answer for nonce 7 at 2023-11-14 22:13:20 UTC; wrong nonce, client mode, stratum 0 and a short packet fail
    let mut answer = [0u8; 48];
    answer[0] = 0x24;
    answer[1] = 2;
    answer[24..32].copy_from_slice(&7u64.to_be_bytes());
    answer[40..44].copy_from_slice(&3_908_988_800u32.to_be_bytes());
    let mut kiss = answer;
    kiss[1] = 0;
    let mut client = answer;
    client[0] = 0x23;
    let sntp_ok = super::sntp::parse(&answer, 7) == Some(1_700_000_000)
        && super::sntp::parse(&answer, 8).is_none()
        && super::sntp::parse(&kiss, 7).is_none()
        && super::sntp::parse(&client, 7).is_none()
        && super::sntp::parse(&answer[..47], 7).is_none();
    unique && find_ok && sntp_ok && text == "2001-09-09 01:46:40 Sun Sep 252 AM 01 UTC +0000 1000000000 % %q"
}

pub fn selftest() -> Vec<(&'static str, bool)> {
    alloc::vec![
        ("clock calendar", conversions()),
        ("clock daylight saving", daylight_saving()),
        ("clock zones and format", tables_and_format()),
    ]
}
