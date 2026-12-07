//! From a place to settings: only the chosen items, only values our tables know.

use super::Place;
use crate::settings::{self, LANGUAGES, REGIONS, Settings};
use crate::{clock, keymap};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What is to be taken over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Items {
    pub zone: bool,
    pub region: bool,
    pub language: bool,
    pub keyboard: bool,
}

impl Items {
    pub const ALL: Items = Items { zone: true, region: true, language: true, keyboard: true };

    /// `zone,region,language,keyboard` in any order; empty means all.
    pub fn parse(list: &str) -> Option<Items> {
        if list.is_empty() {
            return Some(Items::ALL);
        }
        let mut items = Items { zone: false, region: false, language: false, keyboard: false };
        for word in list.split(',') {
            match word.trim() {
                "zone" => items.zone = true,
                "region" => items.region = true,
                "language" => items.language = true,
                "keyboard" => items.keyboard = true,
                _ => return None,
            }
        }
        Some(items)
    }
}

/// The usual keyboard layout of a country, where we have one.
const LAYOUTS: [(&str, &str); 21] = [
    ("DE", "de"),
    ("AT", "de"),
    ("CH", "ch-de"),
    ("US", "us"),
    ("CA", "us"),
    ("AU", "us"),
    ("NZ", "us"),
    ("GB", "uk"),
    ("IE", "uk"),
    ("NL", "nl"),
    ("PL", "pl"),
    ("SE", "se"),
    ("FI", "fi"),
    ("NO", "no"),
    ("DK", "dk"),
    ("FR", "fr"),
    ("ES", "es"),
    ("IT", "it"),
    ("BR", "pt-br"),
    ("RU", "ru"),
    ("LI", "ch-de"),
];

fn region_of(country: &str) -> Option<usize> {
    REGIONS.iter().position(|r| r.id.split_once('_').is_some_and(|(_, c)| c == country))
}

/// Changes `s` and says in one line per item what happened.
fn change(s: &mut Settings, items: Items, place: &Place) -> Vec<String> {
    let mut said = Vec::new();
    let country = place.country.as_deref();
    let region = country.and_then(region_of);
    if items.zone {
        let found = place.zone.as_deref().and_then(|name| clock::zones::ZONES.iter().position(|z| z.name == name));
        said.push(match found {
            Some(zone) => {
                s.zone = zone;
                format!("zone: {}", clock::zones::get(zone).name)
            }
            None => String::from("zone: unchanged (not known)"),
        });
    }
    if items.region {
        said.push(match region {
            Some(region) => {
                s.region = region;
                s.formats = Default::default();
                format!("region: {}", REGIONS[region].id)
            }
            None => String::from("region: unchanged (no formats for this country)"),
        });
    }
    if items.language {
        let code = region.and_then(|r| REGIONS[r].id.split_once('_'));
        said.push(match code.and_then(|(c, _)| settings::find_language(c)) {
            Some(language) => {
                s.language = language;
                format!("language: {}", LANGUAGES[language].0)
            }
            None => String::from("language: unchanged (not available)"),
        });
    }
    if items.keyboard {
        let code = country.and_then(|c| LAYOUTS.iter().find(|l| l.0 == c));
        said.push(match code.and_then(|l| keymap::find(l.1).map(|i| (i, l.1))) {
            Some((layout, name)) => {
                s.layout = layout;
                s.layouts |= 1 << layout;
                format!("keyboard: {name}")
            }
            None => String::from("keyboard: unchanged (no layout for this country)"),
        });
    }
    said
}

/// Applies the chosen items to the running system (not saved: the caller does that).
pub fn apply(items: Items, place: &Place) -> Vec<String> {
    let mut said = Vec::new();
    settings::update(|s| said = change(s, items, place));
    said
}

pub fn selftest() -> bool {
    let mut s = Settings::default();
    let place = Place { country: Some("FR".into()), zone: Some("Europe/Paris".into()) };
    let only_zone = Items::parse("zone").is_some_and(|items| {
        change(&mut s, items, &place);
        clock::zones::get(s.zone).name == "Europe/Paris" && s.region == Settings::default().region
    });
    change(&mut s, Items::ALL, &place);
    let all = REGIONS[s.region].id == "fr_FR" && LANGUAGES[s.language].0 == "fr";
    let before = s.clone();
    change(&mut s, Items::ALL, &Place { country: Some("ZZ".into()), zone: Some("../x".into()) });
    only_zone
        && all
        && s == before
        && Items::parse("zone,nonsense").is_none()
        && LAYOUTS.iter().all(|l| keymap::find(l.1).is_some())
}
