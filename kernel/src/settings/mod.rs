//! System settings: language and region with a format override per category, keyboard layouts, time zone,
//! time display and automatic time. `get()` returns all of it as one plain value, `set()` applies a changed
//! one (keyboard and clock state live in `keymap` and `clock`). Persistence is in `store`.

mod display;
mod regions;
mod selftest;
pub mod store;

#[allow(unused_imports)] // the interface for the taskbar and the settings dialog
pub use display::{clock_text, clock_text_at, date_line, date_text, format_currency, format_number, time_text};
#[allow(unused_imports)]
pub use regions::{DateOrder, LANGUAGES, REGIONS, Region, find_language, find_region};
pub use selftest::selftest;
pub use store::{load_boot_volume, load_text, parse, save_boot_volume, set_key, to_text};

use crate::{clock, keymap};
use core::sync::atomic::{AtomicU32, Ordering};

/// The categories of formats that can follow a region other than the language's own (as in the LXQt dialog).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Numbers = 0,
    Dates = 1,
    Time = 2,
    Currency = 3,
    Units = 4,
    FirstWeekday = 5,
}

pub const CATEGORIES: [(Category, &str); 6] = [
    (Category::Numbers, "numbers"),
    (Category::Dates, "dates"),
    (Category::Time, "time"),
    (Category::Currency, "currency"),
    (Category::Units, "units"),
    (Category::FirstWeekday, "weekday"),
];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// Index into `LANGUAGES`: the language of the system.
    pub language: usize,
    /// Index into `REGIONS`.
    pub region: usize,
    /// Per category: the region whose formats are used instead of `region` (`None`: follow `region`).
    pub formats: [Option<usize>; 6],
    /// Index into `keymap::layouts()` of the active layout.
    pub layout: usize,
    /// Bit mask over the layouts the shortcut switches between.
    pub layouts: u32,
    /// The order the shortcut goes through the enabled layouts (layouts that are not enabled are ignored,
    /// enabled ones that are missing follow in the order of the table).
    pub layout_order: alloc::vec::Vec<usize>,
    pub shortcut: keymap::Shortcut,
    /// Index into `clock::zones::ZONES`.
    pub zone: usize,
    /// The hardware clock keeps local time (Windows) instead of UTC (Linux).
    pub rtc_local: bool,
    /// `Some(true)` 24 hour clock, `Some(false)` AM/PM, `None`: as the region's time format says.
    pub hour24: Option<bool>,
    pub show_weekday: bool,
    pub show_date: bool,
    pub show_seconds: bool,
    /// The ISO week number (`W49`) after the date in the taskbar clock.
    pub show_week: bool,
    /// Set the clock from the network (`ntp sync`). Stored; nothing runs it by itself yet.
    pub auto_time: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            language: 0,
            region: find_region("de_DE").unwrap_or(0),
            formats: [None; 6],
            layout: keymap::find(keymap::DEFAULT).unwrap_or(0),
            layouts: 1 << keymap::find(keymap::DEFAULT).unwrap_or(0),
            layout_order: alloc::vec::Vec::new(),
            shortcut: keymap::Shortcut::Both,
            zone: clock::zones::find("Europe/Berlin").unwrap_or(clock::zones::UTC),
            rtc_local: false,
            hour24: None,
            show_weekday: true,
            show_date: true,
            show_seconds: false,
            show_week: false,
            auto_time: false,
        }
    }
}

static CURRENT: crate::sync::Lock<Option<Settings>> = crate::sync::Lock::new(None);
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Increases whenever `set` changed something, including the keyboard layout list and the layout in
/// `keymap` (so a taskbar compares `generation()` and `keymap::generation()` to know when to redraw).
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

impl Settings {
    /// The region whose formats apply to a category.
    pub fn region_for(&self, category: Category) -> &'static Region {
        &REGIONS[self.formats[category as usize].unwrap_or(self.region).min(REGIONS.len() - 1)]
    }

    pub fn is_hour24(&self) -> bool {
        self.hour24.unwrap_or_else(|| self.region_for(Category::Time).hour24)
    }

    /// Makes the keyboard and the clock follow this value (the rest is read from here when needed).
    pub fn apply(&self) {
        keymap::set_current(self.layout);
        keymap::set_enabled_mask(self.layouts); // after the layout: the old active one drops out of the list
        keymap::set_order(&self.layout_order);
        keymap::set_shortcut(self.shortcut);
        clock::local::set_zone(self.zone);
        clock::local::set_rtc_local(self.rtc_local);
    }
}

/// All settings as they are now.
pub fn get() -> Settings {
    let stored = CURRENT.lock().clone().unwrap_or_default();
    Settings {
        layout: keymap::current(),
        layouts: keymap::enabled_mask(),
        layout_order: keymap::chosen_order(),
        shortcut: keymap::shortcut(),
        zone: clock::local::zone_index(),
        rtc_local: clock::local::rtc_is_local(),
        ..stored
    }
}

/// Takes new settings and applies them. Out of range numbers are clamped to something valid.
pub fn set(mut new: Settings) {
    new.language = new.language.min(LANGUAGES.len() - 1);
    new.region = new.region.min(REGIONS.len() - 1);
    for format in new.formats.iter_mut() {
        *format = format.filter(|&r| r < REGIONS.len());
    }
    new.layout = new.layout.min(keymap::layouts().len() - 1);
    new.zone = new.zone.min(clock::zones::ZONES.len() - 1);
    new.apply();
    *CURRENT.lock() = Some(new);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Changes one thing: `change` gets the current settings and edits them.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut now = get();
    change(&mut now);
    set(now);
}
