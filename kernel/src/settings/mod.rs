//! System settings: language and region with a format override per category, keyboard layouts, time zone,
//! time display and automatic time. `get()` returns all of it as one plain value, `set()` applies a changed
//! one (keyboard and clock state live in `keymap` and `clock`). Persistence is in `store`.

pub mod boot;
mod display;
pub mod keys;
mod regions;
mod selftest;
pub mod store;
pub mod system;
pub mod volumes;

#[allow(unused_imports)] // write_boot_file: `drivers update` in builds with the driver layer
pub use boot::{
    boot_partition, load_boot_volume, location, needs_first_setup, read_boot_file, save_boot_volume, write_boot_file,
};
#[allow(unused_imports)] // the interface for the taskbar and the settings dialog
pub use display::{clock_text, clock_text_at, date_line, date_text, format_currency, format_number, time_text};
#[allow(unused_imports)]
pub use regions::{DateOrder, LANGUAGES, REGIONS, Region, find_language, find_region};
pub use selftest::selftest;
#[allow(unused_imports)] // set_key: the interface for the settings dialog
pub use store::{load_text, parse, set_key, to_text, try_set};

use crate::{clock, keymap};
use alloc::string::String;
use alloc::vec::Vec;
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
    /// Key repeat of every keyboard: milliseconds before a held key repeats (one of `input::repeat::DELAYS`) and
    /// repeats per second (`input::repeat::RATES`).
    pub repeat_delay: u32,
    pub repeat_rate: u32,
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
    /// Set the clock from the network by itself (`clock::sync`, runs when a network card has a link).
    pub auto_time: bool,
    /// The time servers, at most `sntp::MAX_SERVERS`, asked in this order (`name` or `name:port`).
    pub time_servers: Vec<String>,
    /// Choose the time zone by location. Stored only: DerpOS has no location service, nothing acts on it.
    pub auto_zone: bool,
    /// Follow the zone's daylight saving rule; off: the standard offset all year.
    pub dst_auto: bool,
    /// The volumes the shell mounts when it starts, as `mount` takes them (`d1p1` or `home -w`), separated by
    /// commas; the first becomes current. Empty: none.
    pub mount: String,
    /// Paths on DerpFS volumes whose old copies are erased when they are rewritten or removed (derpfs/scrub.rs).
    pub secure_delete: Vec<String>,
    /// Rotation and zoom of the picture on the screen.
    pub display: crate::screen::Mode,
    /// Run `boot.ds`, `terminal.ds` and `gui.ds` of the boot volume (docs/autostart.md).
    pub autostart: bool,
    /// Steps one autostart script may run (the script engine's step budget).
    pub autostart_limit: u64,
    /// Colored output in the shell and the editors (docs/highlight.md).
    pub colors: bool,
    /// Index into `highlight::THEMES`.
    pub color_theme: u8,
    /// Index into `gui::theme::THEMES`: the look of the desktop.
    pub desktop_theme: u8,
    /// Linux's `kernel.perf_event_paranoid`: who may count what (`process/perf.rs`).
    pub perf_paranoid: i8,
    /// How the processors trade speed for power, and whether they may use turbo/boost (`power`).
    pub power_profile: crate::power::Profile,
    pub power_boost: bool,
    /// Volume aliases: (stable key, name), see `volumes`.
    pub aliases: Vec<(String, String)>,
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
            repeat_delay: crate::input::repeat::DEFAULT_DELAY,
            repeat_rate: crate::input::repeat::DEFAULT_RATE,
            zone: clock::zones::find("Europe/Berlin").unwrap_or(clock::zones::UTC),
            rtc_local: false,
            hour24: None,
            show_weekday: true,
            show_date: true,
            show_seconds: false,
            show_week: false,
            auto_time: true,
            time_servers: clock::sntp::DEFAULT_SERVERS.iter().map(|s| String::from(*s)).collect(),
            auto_zone: false,
            dst_auto: true,
            mount: String::new(),
            secure_delete: Vec::new(),
            display: crate::screen::Mode::PLAIN,
            autostart: true,
            autostart_limit: 100_000,
            colors: true,
            color_theme: 0,
            desktop_theme: 0,
            perf_paranoid: 2,
            power_profile: crate::power::Profile::Balanced,
            power_boost: true,
            aliases: Vec::new(),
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
        crate::input::repeat::set(self.repeat_delay, self.repeat_rate);
        clock::local::set_zone(self.zone);
        clock::local::set_rtc_local(self.rtc_local);
        clock::local::set_dst_auto(self.dst_auto);
        crate::screen::set(self.display);
        crate::highlight::configure(self.colors, self.color_theme);
        crate::gui::theme::set(self.desktop_theme);
        crate::power::set(self.power_profile, self.power_boost);
        crate::i18n::set_language(LANGUAGES[self.language.min(LANGUAGES.len() - 1)].0);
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
        dst_auto: clock::local::dst_auto(),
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
    new.time_servers.retain(|s| clock::sntp::split_server(s).is_some());
    new.time_servers.truncate(clock::sntp::MAX_SERVERS);
    new.apply();
    *CURRENT.lock() = Some(new);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// The settings as of the last load from or save to a file, and the keys that file held.
static SAVED: crate::sync::Lock<Option<(Settings, Vec<&'static str>)>> = crate::sync::Lock::new(None);

/// Remembers that a file now holds the current settings for these key names (after a load).
pub fn mark_saved(key_names: &[&'static str]) {
    let now = get();
    *SAVED.lock() = Some((now, key_names.to_vec()));
}

/// Remembers that a file now holds all current settings (after a save).
pub fn mark_saved_all() {
    let names: Vec<&'static str> = keys::KEYS.iter().map(|k| k.name).collect();
    mark_saved(&names);
}

/// One row of `settings get`: the key, its value and where the value comes from: `file` (as in the last loaded
/// or saved file), `default` (not in a file, still the default) or `changed-not-saved`.
pub struct Row {
    pub key: &'static keys::Key,
    pub value: String,
    pub source: &'static str,
}

pub fn table() -> Vec<Row> {
    let (now, defaults) = (get(), Settings::default());
    let saved = SAVED.lock().clone();
    keys::KEYS
        .iter()
        .map(|key| {
            let value = keys::value_of(&now, key);
            let source = match &saved {
                Some((old, names)) if names.contains(&key.name) => {
                    if keys::value_of(old, key) == value {
                        "file"
                    } else {
                        "changed-not-saved"
                    }
                }
                _ if keys::value_of(&defaults, key) == value => "default",
                _ => "changed-not-saved",
            };
            Row { key, value, source }
        })
        .collect()
}

/// Is automatic time on? (Cheap: for the sync thread.)
/// `kernel.perf_event_paranoid`.
pub fn perf_paranoid() -> i8 {
    CURRENT.lock().as_ref().map_or(Settings::default().perf_paranoid, |s| s.perf_paranoid)
}

pub fn auto_time() -> bool {
    CURRENT.lock().as_ref().map_or(Settings::default().auto_time, |s| s.auto_time)
}

/// Autostart on or off and its step limit (cheap: read by every terminal that opens).
pub fn autostart() -> (bool, u64) {
    CURRENT.lock().as_ref().map_or_else(
        || {
            let d = Settings::default();
            (d.autostart, d.autostart_limit)
        },
        |s| (s.autostart, s.autostart_limit),
    )
}

/// The time servers in order.
pub fn time_servers() -> Vec<String> {
    CURRENT.lock().as_ref().map_or_else(|| Settings::default().time_servers, |s| s.time_servers.clone())
}

/// The paths of `Storage.SecureDelete` (read by DerpFS at every write and remove).
pub fn secure_paths() -> Vec<String> {
    CURRENT.lock().as_ref().map_or_else(Vec::new, |s| s.secure_delete.clone())
}

/// Back to the defaults (not saved until `save_boot_volume`).
pub fn reset() {
    set(Settings::default());
}

/// Changes one thing: `change` gets the current settings and edits them.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut now = get();
    change(&mut now);
    set(now);
}
