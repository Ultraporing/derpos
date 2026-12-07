//! The time zone picker: a world map, a search field and a list of the 80 zones with their offset and local time.
//! It replaces the Date & Time page while it is open (Back returns).

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::widgets::{Button, Ev, Item, ListBox, TextField, Ui, Widget, tooltip};
use super::map::{self, MapView};
use super::zonedata::place;
use crate::clock::format::offset_text;
use crate::clock::zones::{self, ZONES};
use crate::clock::{self, civil, local};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What the picker wants the page to do.
pub enum Out {
    Back,
    Zone(usize),
}

pub struct ZonePicker {
    back: Button,
    search: TextField,
    list: ListBox,
    map: MapView,
    /// The zones of the list, by index into `ZONES`.
    shown: Vec<usize>,
    /// The minute the list texts were made for.
    minute: i64,
    area: Rect,
}

/// `UTC-05` or `UTC+05:30`.
pub fn utc_label(seconds: i64) -> String {
    let text = offset_text(seconds, true);
    let short = text.strip_suffix(":00").unwrap_or(&text);
    format!("UTC{short}")
}

/// `EST (UTC-05) New York, United States 03:14`: what the tooltip says about a zone at an instant.
pub fn describe(zone: usize, utc: i64) -> String {
    let (z, p) = (zones::get(zone), place(zone));
    let offset = local::offset_at(z, utc);
    let c = civil::from_unix(utc + offset.seconds);
    let name = if p.country.is_empty() || p.city == "UTC" {
        String::from(p.city)
    } else {
        format!("{}, {}", p.city, p.country)
    };
    format!("{} ({}) {name} {:02}:{:02}", offset.abbreviation, utc_label(offset.seconds), c.hour, c.minute)
}

impl ZonePicker {
    pub fn new() -> ZonePicker {
        ZonePicker {
            back: Button::new("< Back"),
            search: TextField::new("Search for a city or country"),
            list: ListBox::new(),
            map: MapView::new(),
            shown: Vec::new(),
            minute: i64::MIN,
            area: Rect::new(0, 0, 0, 0),
        }
    }

    pub fn layout(&mut self, a: Rect) {
        self.area = a;
        self.back.rect = Rect::new(a.x, a.y, 74, 26);
        self.search.rect = Rect::new(a.x + 84, a.y + 1, (a.w - 84).max(40), 24);
        self.map.rect = Rect::new(a.x, a.y + 34, map::WIDTH, map::HEIGHT);
        let top = a.y + 34 + map::HEIGHT + 8;
        self.list.rect = Rect::new(a.x, top, a.w, (a.y + a.h - top).max(60));
    }

    pub fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        alloc::vec![&mut self.back, &mut self.search, &mut self.list, &mut self.map]
    }

    /// Rebuilds the list for the search text and the time (every minute); marks the chosen zone.
    pub fn refresh(&mut self, current: usize, utc: i64) {
        self.map.zone = current;
        let minute = utc.div_euclid(60);
        if minute == self.minute && self.list.items.len() == self.shown.len() && !self.shown.is_empty() {
            self.list.selected = self.shown.iter().position(|&z| z == current);
            return;
        }
        self.minute = minute;
        let query = self.search.text().to_ascii_lowercase();
        self.shown = (0..ZONES.len())
            .filter(|&i| {
                let p = place(i);
                query.is_empty()
                    || [p.city, p.country, zones::get(i).name].iter().any(|s| s.to_ascii_lowercase().contains(&query))
            })
            .collect();
        let items = self
            .shown
            .iter()
            .map(|&i| {
                let (z, p) = (zones::get(i), place(i));
                let offset = local::offset_at(z, utc);
                let c = civil::from_unix(utc + offset.seconds);
                let name = if p.country.is_empty() || p.city == "UTC" {
                    String::from(p.city)
                } else {
                    format!("{}, {}", p.city, p.country)
                };
                Item::with_extra(&name, &format!("{} {:02}:{:02}", utc_label(offset.seconds), c.hour, c.minute))
            })
            .collect();
        self.list.set_items(items);
        self.list.selected = self.shown.iter().position(|&z| z == current);
    }

    pub fn event(&mut self, index: usize, ev: Ev) -> Option<Out> {
        match (index, ev) {
            (0, Ev::Activated) => Some(Out::Back),
            (1, Ev::Changed) => {
                self.minute = i64::MIN; // rebuild the list
                None
            }
            (2, Ev::Changed) => self.list.selected.and_then(|n| self.shown.get(n)).map(|&z| Out::Zone(z)),
            (3, Ev::Changed) => self.map.clicked.take().map(Out::Zone),
            _ => None,
        }
    }

    pub fn paint(&self, c: &mut Canvas, utc: i64, current: usize) {
        let a = self.area;
        let x = a.x + map::WIDTH + 12;
        let room = ((a.x + a.w - x) / 8).max(0);
        if room < 10 {
            return;
        }
        let (z, p) = (zones::get(current), place(current));
        let offset = local::offset_at(z, utc);
        let now = civil::from_unix(utc + offset.seconds);
        let lines = [
            String::from(z.name),
            format!("{}, {}", p.city, p.country),
            format!("{} {}", offset.abbreviation, utc_label(offset.seconds)),
            String::from(if offset.dst { "Daylight saving time" } else { "Standard time" }),
            format!("{:02}:{:02}:{:02}", now.hour, now.minute, now.second),
        ];
        c.label(x, a.y + 38, "Selected", room, 0x404040);
        for (n, line) in lines.iter().enumerate() {
            c.label(x, a.y + 60 + n as i32 * 20, line, room, BLACK);
        }
        c.label(x, a.y + 34 + map::HEIGHT - 36, "Click the map or use", room, 0x404040);
        c.label(x, a.y + 34 + map::HEIGHT - 18, "Left and Right keys", room, 0x404040);
    }

    pub fn overlay(&self, c: &mut Canvas, ui: &Ui, bounds: Rect, utc: i64) {
        if let Some(zone) = self.map.hovered(ui) {
            tooltip(c, &describe(zone, utc), ui.pointer, bounds);
        }
    }
}

/// The local time of the RTC read once, for the picker (0 if the clock does not work).
pub fn now() -> i64 {
    clock::now().unwrap_or(0)
}
