//! Region & Language: the region (formats), per category overrides under "Detailed Settings", the Examples box and
//! the language list. As in the LXQt dialog; only what `settings` supports (numbers, dates, time, currency, units,
//! first weekday; there is no collation).

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::trace;
use super::super::widgets::{Checkbox, Dropdown, Ev, Item, ListBox, Ui, Widget};
use super::{Env, Page};
use crate::settings::{self, CATEGORIES, Category, LANGUAGES, REGIONS, Settings};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const CATEGORY_NAMES: [&str; 6] = ["Numbers", "Dates", "Time", "Currency", "Units", "First weekday"];
const LABEL: i32 = 112;
const ROW: i32 = 28;

pub struct Region {
    area: Rect,
    region: Dropdown,
    detailed: Checkbox,
    categories: Vec<Dropdown>,
    languages: ListBox,
    /// The last Examples text that was reported.
    reported: String,
}

fn region_names() -> Vec<String> {
    REGIONS.iter().map(|r| String::from(r.name)).collect()
}

impl Region {
    pub fn new() -> Region {
        let names = region_names();
        let mut languages = ListBox::new();
        languages.items = LANGUAGES.iter().map(|l| Item::new(l.1)).collect();
        let mut page = Region {
            area: Rect::new(0, 0, 0, 0),
            region: Dropdown::new(&names),
            detailed: Checkbox::new("Detailed Settings"),
            categories: (0..CATEGORIES.len()).map(|_| Dropdown::new(&names)).collect(),
            languages,
            reported: String::new(),
        };
        page.sync();
        page
    }

    fn left_width(&self) -> i32 {
        ((self.area.w - 20) * 3 / 5).max(200)
    }

    /// The Examples as lines of text: what the formats of the settings make of fixed samples and of now.
    pub fn examples(s: &Settings) -> Vec<(&'static str, String)> {
        let (civil, _) = crate::clock::local::local_time().unwrap_or_else(|| {
            (
                crate::clock::civil::from_unix(1_796_652_309),
                crate::clock::local::offset_at(crate::clock::zones::get(0), 0),
            )
        });
        let shown = Settings { show_seconds: true, ..s.clone() };
        let weekday = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
        let first = s.region_for(Category::FirstWeekday).first_weekday as usize;
        let metric = s.region_for(Category::Units).metric;
        alloc::vec![
            ("Numbers", settings::format_number(s, 123_456_789, 2)),
            ("Dates", settings::date_text(&shown, &civil)),
            ("Time", settings::time_text(&shown, &civil)),
            ("Currency", settings::format_currency(s, 123_450)),
            ("Units", String::from(if metric { "Metric: km, kg, \u{B0}C" } else { "Imperial: mi, lb, \u{B0}F" })),
            ("First weekday", String::from(weekday.get(first).copied().unwrap_or("Monday"))),
        ]
    }

    fn report(&mut self, s: &Settings) {
        let lines = Self::examples(s);
        // the stable ones: date and time change every second
        let text: String =
            lines.iter().filter(|l| l.0 != "Dates" && l.0 != "Time").map(|l| format!("{}={} ", l.0, l.1)).collect();
        if text != self.reported {
            trace::line(&format!("gui: settings examples: {}", text.trim_end()));
            self.reported = text;
        }
    }

    fn detailed_on(&self) -> bool {
        self.detailed.checked
    }
}

impl Page for Region {
    fn layout(&mut self, area: Rect) {
        self.area = area;
        let lw = self.left_width();
        let dd = |y: i32| Rect::new(area.x + LABEL, y, lw - LABEL, 24);
        self.region.rect = dd(area.y);
        self.detailed.rect = Rect::new(area.x, area.y + ROW + 4, lw, 20);
        for (n, d) in self.categories.iter_mut().enumerate() {
            d.rect = dd(area.y + 2 * ROW + 10 + n as i32 * ROW);
            d.max_rows = 6;
        }
        self.region.max_rows = 8;
        let rx = area.x + lw + 20;
        self.languages.rect = Rect::new(rx, area.y + 22, (area.w - lw - 20).max(60), 8 * 20 + 2);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        let detailed = self.detailed.checked;
        let mut all: Vec<&mut dyn Widget> = Vec::new();
        all.push(&mut self.region);
        all.push(&mut self.detailed);
        if detailed {
            all.extend(self.categories.iter_mut().map(|d| d as &mut dyn Widget));
        }
        all.push(&mut self.languages);
        all
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        if ev != Ev::Changed {
            return;
        }
        let categories = if self.detailed_on() { CATEGORIES.len() } else { 0 };
        match index {
            0 => {
                let region = self.region.selected;
                settings::update(|s| s.region = region);
                trace::line(&format!("gui: settings region: {}", REGIONS.get(region).map_or("", |r| r.id)));
            }
            1 => {
                // turning it off puts every category back on the region
                if !self.detailed.checked {
                    settings::update(|s| s.formats = [None; 6]);
                }
                trace::line(&format!("gui: settings detailed: {}", if self.detailed.checked { "on" } else { "off" }));
            }
            n if n < 2 + categories => {
                let (slot, chosen) = (n - 2, self.categories.get(n - 2).map_or(0, |d| d.selected));
                settings::update(|s| {
                    // the region itself needs no override
                    s.formats[slot.min(5)] = (chosen != s.region).then_some(chosen);
                });
                trace::line(&format!(
                    "gui: settings format {}: {}",
                    CATEGORIES.get(slot).map_or("", |c| c.1),
                    REGIONS.get(chosen).map_or("", |r| r.id)
                ));
            }
            _ => {
                if let Some(n) = self.languages.selected {
                    settings::update(|s| s.language = n);
                    trace::line(&format!("gui: settings language: {}", LANGUAGES.get(n).map_or("", |l| l.0)));
                }
            }
        }
        self.sync();
        env.changed();
    }

    fn sync(&mut self) {
        let s = settings::get();
        self.region.selected = s.region;
        for (n, d) in self.categories.iter_mut().enumerate() {
            d.selected = s.formats.get(n).copied().flatten().unwrap_or(s.region);
        }
        self.detailed.checked = self.detailed.checked || s.formats.iter().any(Option::is_some);
        self.languages.selected = Some(s.language);
        self.report(&s);
    }

    fn reset(&mut self, env: &mut Env) {
        let d = Settings::default();
        settings::update(|s| {
            s.region = d.region;
            s.formats = d.formats;
            s.language = d.language;
        });
        self.detailed.checked = false;
        env.changed();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        let lw = self.left_width();
        c.label(a.x, a.y + 4, "Region", 14, BLACK);
        if self.detailed_on() {
            for (n, name) in CATEGORY_NAMES.iter().enumerate() {
                c.label(a.x + 12, a.y + 2 * ROW + 14 + n as i32 * ROW, name, 12, BLACK);
            }
        }
        let rx = a.x + lw + 20;
        c.label(rx, a.y + 4, "Language", 14, BLACK);
        let note =
            "The language of this desktop stays English until translations exist; the list only records your choice.";
        let cols = ((a.w - lw - 20) / 8).max(8) as usize;
        let mut line = String::new();
        let mut y = a.y + 22 + 8 * 20 + 8;
        for word in note.split(' ') {
            if !line.is_empty() && line.len() + 1 + word.len() > cols {
                c.label(rx, y, &line, cols as i32, 0x404040);
                (line, y) = (String::new(), y + 16);
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        c.label(rx, y, &line, cols as i32, 0x404040);
        // the Examples box
        let top = a.y + 22 + 8 * 20 + 8 + 4 * 16 + 14;
        let box_ = Rect::new(a.x, top, a.w, (a.y + a.h - top).clamp(0, 8 * 18 + 14));
        c.frame(box_, 0x606060);
        c.fill(Rect::new(box_.x + 8, box_.y - 8, 80, 16), theme::palette().window);
        c.label(box_.x + 12, box_.y - 8, "Examples", 10, BLACK);
        let s = settings::get();
        let language = LANGUAGES.get(s.language).map_or("", |l| l.1);
        for (n, (name, text)) in Self::examples(&s).iter().enumerate() {
            let y = box_.y + 12 + n as i32 * 18;
            if y + 16 > box_.y + box_.h {
                break;
            }
            c.label(box_.x + 12, y, name, 14, 0x404040);
            c.label(box_.x + 12 + 15 * 8, y, text, ((box_.w - 15 * 8 - 24) / 8).max(0), BLACK);
        }
        let y = box_.y + 12 + 6 * 18;
        c.label(box_.x + 12, y, "Language", 14, 0x404040);
        c.label(box_.x + 12 + 15 * 8, y, language, 20, BLACK);
    }
}
