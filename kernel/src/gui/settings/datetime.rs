//! Date & Time, laid out like the Windows 10 page: the clock, automatic time, the time zone (a picker with a map),
//! the manual change, synchronisation with a time server; a second tab for the time format, what the taskbar clock
//! shows and the hardware clock mode. Everything goes through `settings`, `clock` and `timeapi`.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::trace;
use super::super::widgets::{Button, Dropdown, Ev, Segmented, SpinButton, Toggle, Ui, Widget, big_text};
use super::timezone::{self, Out, ZonePicker};
use super::zonedata::place;
use super::{Env, Page, timeapi};
use crate::clock::format::offset_text;
use crate::clock::{civil, local, zones};
use crate::cpu;
use crate::settings::{self, Settings};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    /// The fields for a manual change.
    Manual,
    Format,
    Picker,
}

const GRAY: u32 = 0x404040;
/// Rows of the main view, from the top of the page.
const CLOCK_Y: i32 = 32;
const DATE_Y: i32 = 84;
const ROW0: i32 = 112;
const ZONE_CAP: i32 = 206;
const ZONE_BTN: i32 = 224;
const DST_Y: i32 = 262;
const SYNC_HEAD: i32 = 300;
const LAST_Y: i32 = 322;
const SERVER_Y: i32 = 346;

pub struct DateTime {
    area: Rect,
    view: View,
    tabs: Segmented,
    // main view
    auto: Toggle,
    auto_zone: Toggle,
    change: Button,
    zone: Button,
    dst: Toggle,
    server: Dropdown,
    sync: Button,
    // manual view
    year: SpinButton,
    month: SpinButton,
    day: SpinButton,
    hour: SpinButton,
    minute: SpinButton,
    second: SpinButton,
    set: Button,
    cancel: Button,
    // format view
    format: Segmented,
    weekday: Toggle,
    date: Toggle,
    seconds: Toggle,
    week: Toggle,
    rtc: Toggle,
    picker: ZonePicker,
    /// The big clock: time, and the date under it.
    big: String,
    day_line: String,
    last_second: u64,
}

impl DateTime {
    pub fn new() -> DateTime {
        let servers = timeapi::servers();
        let mut page = DateTime {
            area: Rect::new(0, 0, 0, 0),
            view: View::Main,
            tabs: Segmented::new(&["Date & Time", "Clock display"]),
            auto: Toggle::new(),
            auto_zone: Toggle::new(),
            change: Button::new("Change"),
            zone: Button::new(""),
            dst: Toggle::new(),
            server: Dropdown::new(&servers),
            sync: Button::new("Sync now"),
            year: SpinButton::new(2000, 2099, 4),
            month: SpinButton::new(1, 12, 2),
            day: SpinButton::new(1, 31, 2),
            hour: SpinButton::new(0, 23, 2),
            minute: SpinButton::new(0, 59, 2),
            second: SpinButton::new(0, 59, 2),
            set: Button::new("Set"),
            cancel: Button::new("Cancel"),
            format: Segmented::new(&["24-hour", "AM/PM"]),
            weekday: Toggle::new(),
            date: Toggle::new(),
            seconds: Toggle::new(),
            week: Toggle::new(),
            rtc: Toggle::new(),
            picker: ZonePicker::new(),
            big: String::new(),
            day_line: String::new(),
            last_second: u64::MAX,
        };
        page.auto_zone.enabled = false;
        page.dst.enabled = false;
        page.sync();
        page
    }

    fn fields_from_clock(&mut self) {
        if let Some((c, _)) = local::local_time() {
            self.year.set(c.year);
            self.month.set(c.month as i64);
            self.day.set(c.day as i64);
            self.hour.set(c.hour as i64);
            self.minute.set(c.minute as i64);
            self.second.set(c.second as i64);
        }
    }

    /// `(UTC+01:00) Berlin`, as Windows labels a zone.
    fn zone_label() -> String {
        let index = local::zone_index();
        let offset = local::offset_at(zones::get(index), timezone::now());
        format!("(UTC{}) {}", offset_text(offset.seconds, true), place(index).city)
    }

    /// The clock texts for the big display (settings format, with seconds).
    fn refresh_clock(&mut self) {
        match local::local_time() {
            Some((c, _)) => {
                let s = Settings {
                    show_seconds: true,
                    show_weekday: true,
                    show_date: true,
                    show_week: false,
                    ..settings::get()
                };
                self.big = settings::time_text(&s, &c);
                self.day_line = settings::date_line(&s, &c);
            }
            None => {
                self.big = String::from("--:--:--");
                self.day_line = String::from(crate::i18n::tr(crate::i18n::T::ClockBroken));
            }
        }
    }

    fn set_clock(&mut self, env: &mut Env) {
        let (year, month) = (self.year.current(), self.month.current() as u32);
        let wall = civil::Civil {
            year,
            month,
            day: (self.day.current() as u32).min(civil::days_in_month(year, month)).max(1),
            hour: self.hour.current() as u32,
            minute: self.minute.current() as u32,
            second: self.second.current() as u32,
        };
        match timeapi::set_clock(&wall) {
            Ok(()) => {
                trace::line(&format!(
                    "gui: settings set time: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    wall.year, wall.month, wall.day, wall.hour, wall.minute, wall.second
                ));
                env.status = String::from("The clock is set");
                self.view = View::Main;
                env.focus = Some(4); // the Change button
            }
            Err(e) => {
                trace::line(&format!("gui: settings set time failed: {e}"));
                env.status = format!("The clock was not set: {e}");
            }
        }
    }

    fn main_event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        match (index, ev) {
            (0, Ev::Changed) => self.view = if self.tabs.selected == 0 { View::Main } else { View::Format },
            (1, Ev::Changed) => {
                let on = self.auto.on;
                settings::update(|s| s.auto_time = on);
                trace::line(&format!("gui: settings automatic time: {}", if on { "on" } else { "off" }));
                env.changed();
            }
            (3, Ev::Activated) => {
                self.view = View::Manual;
                self.fields_from_clock();
                env.focus = Some(1);
                trace::line("gui: settings manual time opened");
            }
            (4, Ev::Activated) => {
                self.view = View::Picker;
                self.last_second = u64::MAX; // fill the list now
                env.focus = Some(3); // the list
                trace::line("gui: settings time zone picker opened");
            }
            (6, Ev::Changed) => {
                timeapi::set_server(self.server.text());
                env.changed();
                trace::line(&format!("gui: settings time server: {}", self.server.text()));
            }
            (7, Ev::Activated) => {
                timeapi::sync_now();
                trace::line(&format!("gui: settings sync started: {}", self.server.text()));
            }
            _ => {}
        }
    }

    fn format_event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        if ev != Ev::Changed {
            return;
        }
        let (weekday, date, seconds, week) = (self.weekday.on, self.date.on, self.seconds.on, self.week.on);
        match index {
            0 => {
                self.view = if self.tabs.selected == 0 { View::Main } else { View::Format };
                return;
            }
            1 => {
                let hour24 = self.format.selected == 0;
                settings::update(|s| s.hour24 = Some(hour24));
                trace::line(&format!("gui: settings time format: {}", if hour24 { "24h" } else { "12h" }));
            }
            2..=5 => {
                settings::update(|s| {
                    (s.show_weekday, s.show_date, s.show_seconds, s.show_week) = (weekday, date, seconds, week)
                });
                trace::line(&format!(
                    "gui: settings clock: weekday={} date={} seconds={} week={}",
                    weekday as u8, date as u8, seconds as u8, week as u8
                ));
            }
            _ => {
                timeapi::set_rtc_local(self.rtc.on);
                trace::line(&format!("gui: settings hardware clock: {}", if self.rtc.on { "local" } else { "utc" }));
            }
        }
        env.changed();
    }

    fn rows(&self) -> [(i32, &'static str); 3] {
        [
            (ROW0, "Set the time automatically"),
            (ROW0 + 30, "Set the time zone automatically"),
            (DST_Y, "Adjust for daylight saving time automatically"),
        ]
    }
}

impl Page for DateTime {
    fn layout(&mut self, a: Rect) {
        self.area = a;
        self.tabs.rect = Rect::new(a.x, a.y, 280.min(a.w), 26);
        match self.view {
            View::Picker => self.picker.layout(a),
            View::Main => {
                let y = a.y;
                self.auto.rect = Rect::new(a.x, y + ROW0 - 2, 40, 20);
                self.auto_zone.rect = Rect::new(a.x, y + ROW0 + 28, 40, 20);
                self.change.rect = Rect::new(a.x + 260, y + ROW0 + 56, 90, 26);
                self.zone.rect = Rect::new(a.x, y + ZONE_BTN, a.w.min(420), 26);
                self.dst.rect = Rect::new(a.x, y + DST_Y - 2, 40, 20);
                self.server.rect = Rect::new(a.x + 110, y + SERVER_Y, 190.min(a.w - 110), 24);
                self.sync.rect = Rect::new(a.x + 310, y + SERVER_Y - 1, 100, 26);
                self.server.max_rows = 3;
            }
            View::Manual => {
                let cx = a.x + 70;
                let (y1, y2) = (a.y + 40, a.y + 76);
                self.year.rect = Rect::new(cx, y1, 84, 24);
                self.month.rect = Rect::new(cx + 92, y1, 62, 24);
                self.day.rect = Rect::new(cx + 162, y1, 62, 24);
                self.hour.rect = Rect::new(cx, y2, 62, 24);
                self.minute.rect = Rect::new(cx + 70, y2, 62, 24);
                self.second.rect = Rect::new(cx + 140, y2, 62, 24);
                self.set.rect = Rect::new(cx, a.y + 120, 80, 26);
                self.cancel.rect = Rect::new(cx + 90, a.y + 120, 80, 26);
            }
            View::Format => {
                self.format.rect = Rect::new(a.x + 130, a.y + 44, 200.min(a.w - 130), 24);
                for (n, t) in
                    [&mut self.weekday, &mut self.date, &mut self.seconds, &mut self.week].into_iter().enumerate()
                {
                    t.rect = Rect::new(a.x, a.y + 112 + n as i32 * 28, 40, 20);
                }
                self.rtc.rect = Rect::new(a.x, a.y + 112 + 4 * 28 + 24, 40, 20);
            }
        }
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        match self.view {
            View::Picker => self.picker.widgets(),
            View::Main => alloc::vec![
                &mut self.tabs,
                &mut self.auto,
                &mut self.auto_zone,
                &mut self.change,
                &mut self.zone,
                &mut self.dst,
                &mut self.server,
                &mut self.sync,
            ],
            View::Manual => alloc::vec![
                &mut self.year,
                &mut self.month,
                &mut self.day,
                &mut self.hour,
                &mut self.minute,
                &mut self.second,
                &mut self.set,
                &mut self.cancel,
            ],
            View::Format => alloc::vec![
                &mut self.tabs,
                &mut self.format,
                &mut self.weekday,
                &mut self.date,
                &mut self.seconds,
                &mut self.week,
                &mut self.rtc,
            ],
        }
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        match self.view {
            View::Picker => match self.picker.event(index, ev) {
                Some(Out::Back) => {
                    self.view = View::Main;
                    self.sync();
                    env.focus = Some(5); // the zone button
                }
                Some(Out::Zone(zone)) => {
                    if zone != local::zone_index() {
                        timeapi::set_zone(zone);
                        trace::line(&format!("gui: settings zone: {}", zones::get(zone).name));
                        env.changed();
                    }
                }
                None => {}
            },
            View::Main => {
                self.main_event(index, ev, env);
                if matches!(index, 1) {
                    self.sync();
                }
            }
            View::Manual => match (index, ev) {
                (6, Ev::Activated) => self.set_clock(env),
                (7, Ev::Activated) => {
                    self.view = View::Main;
                    env.focus = Some(4);
                }
                _ => {}
            },
            View::Format => self.format_event(index, ev, env),
        }
    }

    fn sync(&mut self) {
        let s = settings::get();
        self.auto.on = s.auto_time;
        self.change.enabled = !s.auto_time;
        self.format.selected = if s.is_hour24() { 0 } else { 1 };
        self.weekday.on = s.show_weekday;
        self.date.on = s.show_date;
        self.seconds.on = s.show_seconds;
        self.week.on = s.show_week;
        self.rtc.on = s.rtc_local;
        self.auto_zone.on = timeapi::auto_zone().unwrap_or(false);
        self.dst.on = timeapi::dst_auto();
        self.server.selected = timeapi::selected_server(&timeapi::servers());
        self.zone.text = Self::zone_label();
        self.tabs.selected = (self.view == View::Format) as usize;
        self.refresh_clock();
    }

    fn reset(&mut self, env: &mut Env) {
        let d = Settings::default();
        timeapi::set_rtc_local(d.rtc_local);
        timeapi::set_zone(d.zone);
        settings::update(|s| {
            s.auto_time = d.auto_time;
            s.hour24 = d.hour24;
            (s.show_weekday, s.show_date, s.show_seconds, s.show_week) =
                (d.show_weekday, d.show_date, d.show_seconds, d.show_week);
        });
        env.changed();
    }

    fn tick(&mut self, env: &mut Env) {
        if let Some(line) = timeapi::poll() {
            trace::line(&format!("gui: settings sync: {line}"));
            env.status = format!("Synchronisation {line}");
        }
        self.sync.enabled = !timeapi::sync_status().busy;
        let second = env.ticks / cpu::TIMER_HZ;
        if second == self.last_second {
            return;
        }
        self.last_second = second;
        match self.view {
            View::Picker => self.picker.refresh(local::zone_index(), timezone::now()),
            View::Manual => {}
            _ => self.refresh_clock(),
        }
        self.zone.text = Self::zone_label();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        let label = |c: &mut Canvas, x: i32, y: i32, s: &str| c.label(x, y, s, ((a.x + a.w - x) / 8).max(0), BLACK);
        match self.view {
            View::Picker => self.picker.paint(c, timezone::now(), local::zone_index()),
            View::Main => {
                big_text(c, a.x, a.y + CLOCK_Y, &self.big, 3, theme::palette().title_active);
                label(c, a.x, a.y + DATE_Y, &self.day_line);
                for (y, text) in self.rows() {
                    label(c, a.x + 50, a.y + y, text);
                }
                label(c, a.x + 50 + 32 * 8, a.y + ROW0 + 30, "(no location service)");
                label(c, a.x, a.y + ROW0 + 62, "Set the date and time manually");
                label(c, a.x, a.y + ZONE_CAP, "Time zone");
                c.label(a.x, a.y + SYNC_HEAD, "Synchronise your clock", 24, theme::palette().title_active);
                let status = timeapi::sync_status();
                let last = match (&status.last_ok, &status.error, status.busy) {
                    (_, _, true) => String::from("Asking the time server ..."),
                    (Some(t), _, _) => format!("Last successful time synchronisation: {t}"),
                    (None, Some(e), _) => format!("The last synchronisation failed: {e}"),
                    (None, None, _) => String::from("Last successful time synchronisation: never"),
                };
                c.label(a.x, a.y + LAST_Y, &last, (a.w / 8).max(0), GRAY);
                label(c, a.x, a.y + SERVER_Y + 4, "Time server:");
            }
            View::Manual => {
                c.label(a.x, a.y + 4, "Change date and time", 24, theme::palette().title_active);
                label(c, a.x, a.y + 44, "Date");
                label(c, a.x, a.y + 80, "Time");
                label(c, a.x + 70 + 84 + 3, a.y + 44, "-");
                label(c, a.x + 70 + 92 + 62 + 3, a.y + 44, "-");
                label(c, a.x + 70 + 62 + 3, a.y + 80, ":");
                label(c, a.x + 70 + 70 + 62 + 3, a.y + 80, ":");
            }
            View::Format => {
                label(c, a.x, a.y + 48, "Time format");
                c.label(a.x, a.y + 84, "Clock in the taskbar", 24, theme::palette().title_active);
                for (n, name) in ["Week day", "Date", "Seconds", "Week numbers"].iter().enumerate() {
                    label(c, a.x + 50, a.y + 112 + n as i32 * 28 + 2, name);
                }
                label(c, a.x + 50, a.y + 112 + 4 * 28 + 26, "Hardware clock keeps local time (Windows style)");
            }
        }
    }

    fn overlay(&self, c: &mut Canvas, ui: &Ui, bounds: Rect) {
        if self.view == View::Picker {
            self.picker.overlay(c, ui, bounds, timezone::now());
        }
    }
}
