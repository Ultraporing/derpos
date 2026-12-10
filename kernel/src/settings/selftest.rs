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
    s.auto_time = false;
    s.auto_zone = true;
    s.dst_auto = false;
    s.time_servers = alloc::vec![String::from("10.0.2.2:12345"), String::from("pool.ntp.org")];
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
        && report.as_ref().is_ok_and(|r| r.applied == 3 && r.ignored == 10 && r.problems.len() == 8)
        && report.as_ref().is_ok_and(|r| r.problems[0] == "line 2: no key = value (region)")
        && parse(&many, &mut s).is_ok()
}

/// Saving keeps comments and unknown lines, replaces values (also under an alias), drops repeats.
fn merge() -> bool {
    let mut s = Settings::default();
    s.region = find_region("fr_FR").unwrap_or(0);
    // an old flat file becomes the new format, its comments stay
    let flat = store::merge_text("# mine\nfoo = 1\nregion = it_IT\nzone=UTC\nregion=us\n", &s);
    let lines: Vec<&str> = flat.lines().collect();
    let migrated = lines[..2] == ["# mine", "foo = 1"]
        && flat.contains("\n[Region]\nLanguage = en\nRegion = fr_FR\n")
        && flat.matches("Region = ").count() == 1
        && !flat.contains("zone=")
        && flat.contains("TimeServers = time.cloudflare.com,");
    // a file in the new format: values replaced in place under the spelling the user chose, missing keys added
    let new = store::merge_text("[region]\n# note\nREGION = it_IT\n[DateTime]\ntimezone = UTC\n", &s);
    let lines: Vec<&str> = new.lines().collect();
    let kept = lines[..2] == ["[region]", "Language = en"]
        && new.contains("\n# note\nREGION = fr_FR\n")
        && new.contains("\ntimezone = Europe/Berlin\n")
        && new.contains("[Keyboard]\nLayout = ");
    let found = keys::find("ntp.servers", None).map(|k| k.name) == Some("TimeServers")
        && keys::find("DATETIME.dstauto", None).map(|k| k.name) == Some("DstAuto")
        && keys::find("zone", None).map(|k| k.name) == Some("Timezone")
        && keys::find("Layouts", Some("Keyboard")).is_some()
        && keys::find("Nope", None).is_none();
    migrated && kept && found
}

/// Aliases: read back, a removed one does not survive a merge, bad lines are refused one by one.
fn aliases() -> bool {
    let mut s = Settings::default();
    s.aliases = alloc::vec![(String::from("gpt-0123abcd-0000"), String::from("Games"))];
    let mut back = Settings::default();
    let read = parse(to_text(&s).as_bytes(), &mut back).is_ok() && back.aliases == s.aliases;
    let old = "[Region]\nRegion = de_DE\n[Volumes]\ngpt-0123abcd-0000 = Games\nfs-fat-1234abcd = Old\n";
    let merged = store::merge_text(old, &s);
    let removed = !merged.contains("Old") && merged.matches("[Volumes]").count() == 1 && merged.contains("= Games");
    let mut checked = Settings::default();
    let text = b"[Volumes]\nd0p1 = A\ngpt-0123abcd-0000 = B/C\ngpt-0123abcd-0000 = Fine\nfs-fat-1234abcd = fine\n";
    let report = parse(text, &mut checked);
    let refused = report.is_ok_and(|r| r.ignored == 3 && r.applied == 1) && checked.aliases.len() == 1;
    read && removed && refused && volumes::selftest()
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
    alloc::vec![("settings file and formats", round_trip() && hostile() && formats() && merge() && aliases())]
}
