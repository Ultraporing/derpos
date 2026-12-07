//! Self test of the settings file parser (also with hostile input) and the formats.

use super::*;
use crate::clock::civil::from_unix;
use alloc::vec::Vec;

fn round_trip() -> bool {
    let mut s = Settings::default();
    s.region = find_region("fr_FR").unwrap_or(0);
    s.formats[Category::Time as usize] = find_region("en_US");
    s.layout = keymap::find("fr").unwrap_or(0);
    s.layouts = 1 << s.layout | 1 << keymap::find("us").unwrap_or(0);
    s.layout_order = alloc::vec![s.layout, keymap::find("us").unwrap_or(0)]; // fr before us, against the table
    s.show_week = true;
    s.zone = clock::zones::find("Asia/Kolkata").unwrap_or(0);
    s.hour24 = Some(false);
    s.show_seconds = true;
    s.show_weekday = false;
    s.auto_time = true;
    s.rtc_local = true;
    let mut back = Settings::default();
    let report = parse(to_text(&s).as_bytes(), &mut back);
    back == s && report.is_ok_and(|r| r.ignored == 0 && r.applied >= 12)
}

fn hostile() -> bool {
    let mut s = Settings::default();
    let before = s.clone();
    let too_large = alloc::vec![b'a'; store::MAX_BYTES + 1];
    let refused = parse(&too_large, &mut s).is_err() && s == before;
    let junk: Vec<u8> = (0..3000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let survives = parse(&junk, &mut s).is_ok();
    s = before.clone();
    let text = b"# comment\nregion\n=x\nregion=xx_XX\nunknown=1\nregion=fr_FR\nregion=it_IT\ntimezone=Mars/Base\n\
                 keyboard.layouts=de,nonsense\nkeyboard.layouts=\nclock.seconds=maybe\nformat.bogus=de_DE\n\
                 language=pl\n\xff\xfe=\x00\n";
    let report = parse(text, &mut s);
    let kept = s.region == find_region("it_IT").unwrap_or(99) // the last valid one wins
        && s.language == find_language("pl").unwrap_or(99)
        && s.zone == before.zone
        && s.layouts == before.layouts
        && !s.show_seconds;
    let many: Vec<u8> = (0..400).flat_map(|_| b"region=de_DE\n".iter().copied()).take(MAX_LINES_BYTES).collect();
    refused
        && survives
        && kept
        && report == Ok(store::Report { applied: 3, ignored: 10 })
        && parse(&many, &mut s).is_ok()
}

const MAX_LINES_BYTES: usize = store::MAX_BYTES;

fn formats() -> bool {
    let de = Settings::default();
    let us = Settings { region: find_region("en_US").unwrap_or(0), ..Settings::default() };
    let c = from_unix(1_000_000_000 + 12 * 3600); // 2001-09-09 13:46:40
    let mut seconds = us.clone();
    seconds.show_seconds = true;
    let mut mixed = de.clone();
    mixed.formats[Category::Dates as usize] = find_region("ja_JP");
    time_text(&de, &c) == "13:46"
        && time_text(&us, &c) == "1:46 PM"
        && time_text(&seconds, &c) == "1:46:40 PM"
        && date_text(&de, &c) == "09.09.2001"
        && date_text(&us, &c) == "09/09/2001"
        && date_text(&mixed, &c) == "2001/09/09"
        && format_number(&de, 1_234_567, 2) == "12.345,67"
        && format_number(&us, -1_234_567, 2) == "-12,345.67"
        && format_number(&us, 5, 0) == "5"
        && format_number(&us, 1_000, 0) == "1,000"
        && REGIONS.iter().all(|r| clock::zones::find(r.zone).is_some() && keymap::find(r.keyboard).is_some())
}

pub fn selftest() -> Vec<(&'static str, bool)> {
    alloc::vec![("settings file and formats", round_trip() && hostile() && formats())]
}
