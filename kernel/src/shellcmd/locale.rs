//! `locale`: language, region and the format categories.

use crate::settings::{self, CATEGORIES, Category, LANGUAGES, REGIONS, Settings};
use crate::{clock, println, script};
use alloc::string::String;
use alloc::vec::Vec;

fn show() {
    let s = settings::get();
    println!("language: {} ({})", LANGUAGES[s.language].0, LANGUAGES[s.language].1);
    println!("region:   {} ({})", REGIONS[s.region].id, REGIONS[s.region].name);
    for (category, name) in CATEGORIES {
        let region = s.region_for(category);
        let own = if s.formats[category as usize].is_some() { " (own)" } else { "" };
        println!("  {name:<9} {}{own}", region.id);
    }
    let number = settings::format_number(&s, 123_456_789, 2);
    let money = settings::format_currency(&s, 123_456_789);
    let unit = if s.region_for(Category::Units).metric { "metric" } else { "imperial" };
    let hours = if s.is_hour24() { "24 hour" } else { "AM/PM" };
    println!("number: {number}   currency: {money}   units: {unit}   clock: {hours}   first weekday: {}", weekday(&s));
    if let Some(utc) = clock::now() {
        println!("now: {}", settings::clock_text_at(&s, utc));
    }
}

fn weekday(s: &Settings) -> &'static str {
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"]
        [s.region_for(Category::FirstWeekday).first_weekday as usize % 7]
}

fn list() {
    println!("regions:");
    for r in REGIONS.iter() {
        println!("  {}  {}", r.id, r.name);
    }
    println!("languages:");
    for (code, name) in LANGUAGES.iter() {
        println!("  {code}  {name}");
    }
}

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

/// `locale [list | set <region> | language <code> | format <category> <region|default> | hours 24|12|auto]`.
pub fn locale(args: &str) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["show"] => show(),
        ["list"] => list(),
        ["set", id] => match settings::find_region(id) {
            Some(i) => {
                settings::update(|s| s.region = i);
                show();
            }
            None => fail("locale: unknown region (see: locale list)"),
        },
        ["language", code] => match settings::find_language(code) {
            Some(i) => settings::update(|s| s.language = i),
            None => fail("locale: unknown language (see: locale list)"),
        },
        ["format", name, region] => {
            let category = CATEGORIES.iter().find(|(_, n)| n == name).map(|(c, _)| *c);
            let value = if *region == "default" { Some(None) } else { settings::find_region(region).map(Some) };
            match (category, value) {
                (Some(c), Some(v)) => settings::update(|s| s.formats[c as usize] = v),
                _ => fail("usage: locale format numbers|dates|time|currency|units|weekday <region|default>"),
            }
        }
        ["hours", mode] => match *mode {
            "24" => settings::update(|s| s.hour24 = Some(true)),
            "12" => settings::update(|s| s.hour24 = Some(false)),
            "auto" => settings::update(|s| s.hour24 = None),
            _ => fail("usage: locale hours 24|12|auto"),
        },
        _ => fail(
            "usage: locale [list | set <region> | language <code> | format <category> <region|default> | hours 24|12|auto]",
        ),
    }
}
