//! Date & Time: automatic time (SNTP), the date and time fields, the time zone (a picker with a map), the time
//! format and what the taskbar clock shows, and whether the hardware clock keeps local time.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::trace;
use super::super::widgets::{Button, Ev, Label, Segmented, SpinButton, Toggle, Ui, Widget};
use super::timezone::{self, Out, ZonePicker};
use super::{Env, Page};
use crate::clock::{self, civil, local, zones};
use crate::cpu;
use crate::settings;
use crate::sync::Lock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// The answer of the SNTP task, taken by the page.
static SYNC: Lock<Option<Result<i64, String>>> = Lock::new(None);
static SYNCING: AtomicBool = AtomicBool::new(false);

const LABEL: i32 = 190;
const ROW: i32 = 26;

pub struct DateTime {
    area: Rect,
    auto: Toggle,
    sync: Button,
    note: Label,
    year: SpinButton,
    month: SpinButton,
    day: SpinButton,
    hour: SpinButton,
    minute: SpinButton,
    second: SpinButton,
    set: Button,
    zone: Button,
    format: Segmented,
    weekday: Toggle,
    date: Toggle,
    seconds: Toggle,
    week: Toggle,
    rtc: Toggle,
    picker: ZonePicker,
    picking: bool,
    /// The fields were edited: stop copying the clock into them until Set.
    edited: bool,
    last_second: u64,
}

impl DateTime {
    pub fn new() -> DateTime {
        let mut page = DateTime {
            area: Rect::new(0, 0, 0, 0),
            auto: Toggle::new(),
            sync: Button::new("Sync now"),
            note: Label::new(""),
            year: SpinButton::new(2000, 2099, 4),
            month: SpinButton::new(1, 12, 2),
            day: SpinButton::new(1, 31, 2),
            hour: SpinButton::new(0, 23, 2),
            minute: SpinButton::new(0, 59, 2),
            second: SpinButton::new(0, 59, 2),
            set: Button::new("Set"),
            zone: Button::new(""),
            format: Segmented::new(&["24-hour", "AM/PM"]),
            weekday: Toggle::new(),
            date: Toggle::new(),
            seconds: Toggle::new(),
            week: Toggle::new(),
            rtc: Toggle::new(),
            picker: ZonePicker::new(),
            picking: false,
            edited: false,
            last_second: u64::MAX,
        };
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

    fn zone_text() -> String {
        let index = local::zone_index();
        let (z, p) = (zones::get(index), super::zonedata::place(index));
        let offset = local::offset_at(z, timezone::now());
        format!("{}, {}  {} {}", p.city, p.country, offset.abbreviation, timezone::utc_label(offset.seconds))
    }

    /// Takes the clock fields as a time of the chosen zone and writes the hardware clock.
    fn set_clock(&mut self, env: &mut Env) {
        let (year, month) = (self.year.current(), self.month.current() as u32);
        let day = (self.day.current() as u32).min(civil::days_in_month(year, month)).max(1);
        let wall = civil::Civil {
            year,
            month,
            day,
            hour: self.hour.current() as u32,
            minute: self.minute.current() as u32,
            second: self.second.current() as u32,
        };
        let result = civil::to_unix(&wall)
            .ok_or("that date does not exist")
            .map(|t| local::local_to_utc(zones::get(local::zone_index()), t))
            .and_then(clock::set_time);
        match result {
            Ok(()) => {
                trace::line(&format!(
                    "gui: settings set time: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    wall.year, wall.month, wall.day, wall.hour, wall.minute, wall.second
                ));
                env.status = String::from("The clock is set");
                self.edited = false;
                self.fields_from_clock();
            }
            Err(e) => {
                trace::line(&format!("gui: settings set time failed: {e}"));
                env.status = format!("The clock was not set: {e}");
            }
        }
    }

    fn start_sync(&mut self) {
        if SYNCING.swap(true, Ordering::AcqRel) {
            return;
        }
        *SYNC.lock() = None;
        self.note.set(&format!("Asking {} ...", clock::sntp::DEFAULT_SERVER));
        crate::task::spawn(|| {
            let answer = clock::sntp::query(clock::sntp::DEFAULT_SERVER);
            *SYNC.lock() = Some(answer);
        });
    }

    /// The answer of a sync, if it came.
    fn take_sync(&mut self) {
        let Some(answer) = SYNC.lock().take() else { return };
        SYNCING.store(false, Ordering::Release);
        let result = answer.and_then(|utc| {
            let before = clock::now();
            clock::set_time(utc).map(|()| before.map_or(0, |b| utc - b)).map_err(String::from)
        });
        match result {
            Ok(off) => {
                trace::line(&format!("gui: settings sync: ok, the clock was {off} s off"));
                self.note.set(&format!("Synchronized with {}: the clock was {off} s off", clock::sntp::DEFAULT_SERVER));
                self.edited = false;
                self.fields_from_clock();
            }
            Err(e) => {
                trace::line(&format!("gui: settings sync failed: {e}"));
                self.note.set(&format!("Sync failed: {e}"));
            }
        }
    }

    fn toggles(&mut self, index: usize) {
        let (weekday, date, seconds, week) = (self.weekday.on, self.date.on, self.seconds.on, self.week.on);
        let (hour24, rtc) = (self.format.selected == 0, self.rtc.on);
        match index {
            0 => {
                let on = self.auto.on;
                settings::update(|s| s.auto_time = on);
                trace::line(&format!("gui: settings automatic time: {}", if on { "on" } else { "off" }));
            }
            10 => {
                settings::update(|s| s.hour24 = Some(hour24));
                trace::line(&format!("gui: settings time format: {}", if hour24 { "24h" } else { "12h" }));
            }
            11..=14 => {
                settings::update(|s| {
                    (s.show_weekday, s.show_date, s.show_seconds, s.show_week) = (weekday, date, seconds, week)
                });
                trace::line(&format!(
                    "gui: settings clock: weekday={} date={} seconds={} week={}",
                    weekday as u8, date as u8, seconds as u8, week as u8
                ));
            }
            _ => {
                // the hardware clock keeps the same instant: read it first, write it back in the new mode
                let now = clock::now();
                settings::update(|s| s.rtc_local = rtc);
                if let Some(t) = now {
                    let _ = clock::set_time(t);
                }
                trace::line(&format!("gui: settings hardware clock: {}", if rtc { "local" } else { "utc" }));
            }
        }
    }

    fn choose_zone(&mut self, zone: usize) {
        if zone == local::zone_index() {
            return;
        }
        let now = clock::now();
        settings::update(|s| s.zone = zone);
        if settings::get().rtc_local
            && let Some(t) = now
        {
            let _ = clock::set_time(t);
        }
        let name = zones::get(zone).name;
        trace::line(&format!("gui: settings zone: {name}"));
        self.fields_from_clock();
    }
}

impl Page for DateTime {
    fn layout(&mut self, a: Rect) {
        self.area = a;
        if self.picking {
            self.picker.layout(a);
            return;
        }
        let x = a.x + LABEL;
        let mut y = a.y;
        self.auto.rect = Rect::new(x, y, 40, 20);
        self.sync.rect = Rect::new(x + 56, y - 3, 100, 26);
        self.note.rect = Rect::new(a.x, y + ROW, a.w, 16);
        y += ROW + 28;
        let cx = a.x + 70;
        self.year.rect = Rect::new(cx, y, 84, 24);
        self.month.rect = Rect::new(cx + 92, y, 62, 24);
        self.day.rect = Rect::new(cx + 162, y, 62, 24);
        y += ROW + 4;
        self.hour.rect = Rect::new(cx, y, 62, 24);
        self.minute.rect = Rect::new(cx + 70, y, 62, 24);
        self.second.rect = Rect::new(cx + 140, y, 62, 24);
        self.set.rect = Rect::new(cx + 214, y, 70, 24);
        y += ROW + 12;
        self.zone.rect = Rect::new(a.x + 110, y, (a.w - 110).max(100), 26);
        y += ROW + 8;
        self.format.rect = Rect::new(a.x + 110, y, 200.min(a.w - 110), 24);
        y += ROW + 22;
        for (n, t) in [&mut self.weekday, &mut self.date, &mut self.seconds, &mut self.week].into_iter().enumerate() {
            t.rect = Rect::new(x, y + n as i32 * ROW, 40, 20);
        }
        y += 4 * ROW + 14;
        self.rtc.rect = Rect::new(x, y, 40, 20);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        if self.picking {
            return self.picker.widgets();
        }
        alloc::vec![
            &mut self.auto,
            &mut self.sync,
            &mut self.year,
            &mut self.month,
            &mut self.day,
            &mut self.hour,
            &mut self.minute,
            &mut self.second,
            &mut self.set,
            &mut self.zone,
            &mut self.format,
            &mut self.weekday,
            &mut self.date,
            &mut self.seconds,
            &mut self.week,
            &mut self.rtc,
        ]
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        if self.picking {
            match self.picker.event(index, ev) {
                Some(Out::Back) => {
                    self.picking = false;
                    self.sync();
                    env.focus = Some(10); // the zone button
                }
                Some(Out::Zone(zone)) => {
                    self.choose_zone(zone);
                    env.changed();
                }
                None => {}
            }
            return;
        }
        match (index, ev) {
            (1, Ev::Activated) => self.start_sync(),
            (2..=7, Ev::Changed) => self.edited = true,
            (8, Ev::Activated) => self.set_clock(env),
            (9, Ev::Activated) => {
                self.picking = true;
                self.last_second = u64::MAX; // fill the list now
                env.focus = Some(3); // the list
                trace::line("gui: settings time zone picker opened");
            }
            (0 | 10..=15, Ev::Changed) => {
                self.toggles(index);
                env.changed();
            }
            _ => {}
        }
    }

    fn sync(&mut self) {
        let s = settings::get();
        self.auto.on = s.auto_time;
        self.format.selected = if s.is_hour24() { 0 } else { 1 };
        self.weekday.on = s.show_weekday;
        self.date.on = s.show_date;
        self.seconds.on = s.show_seconds;
        self.week.on = s.show_week;
        self.rtc.on = s.rtc_local;
        self.zone.text = Self::zone_text();
        if self.note.text.is_empty() {
            self.note.set("Automatic time is only recorded; use Sync now to set the clock over the network.");
        }
        if !self.edited {
            self.fields_from_clock();
        }
    }

    fn tick(&mut self, env: &mut Env) {
        self.take_sync();
        self.sync.enabled = !SYNCING.load(Ordering::Acquire);
        let second = env.ticks / cpu::TIMER_HZ;
        if second == self.last_second {
            return;
        }
        self.last_second = second;
        if self.picking {
            let utc = timezone::now();
            self.picker.refresh(local::zone_index(), utc);
        } else if !self.edited {
            self.fields_from_clock();
        }
        self.zone.text = Self::zone_text();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        if self.picking {
            self.picker.paint(c, timezone::now(), local::zone_index());
            return;
        }
        let x = a.x;
        c.label(x, a.y + 2, "Automatic Date & Time", 24, BLACK);
        self.note.draw(c);
        let mut y = a.y + ROW + 28;
        c.label(x, y + 4, "Date", 8, BLACK);
        c.label(a.x + 70 + 84 + 2, y + 4, "-", 1, BLACK);
        c.label(a.x + 70 + 92 + 62 + 2, y + 4, "-", 1, BLACK);
        y += ROW + 4;
        c.label(x, y + 4, "Time", 8, BLACK);
        c.label(a.x + 70 + 62 + 2, y + 4, ":", 1, BLACK);
        c.label(a.x + 70 + 70 + 62 + 2, y + 4, ":", 1, BLACK);
        y += ROW + 12;
        c.label(x, y + 5, "Time Zone", 12, BLACK);
        y += ROW + 8;
        c.label(x, y + 4, "Time Format", 12, BLACK);
        y += ROW + 4;
        c.label(x, y, "Clock & Calendar", 20, 0x1C3F94);
        y += 18;
        for (n, name) in ["Week day", "Date", "Seconds", "Week numbers"].iter().enumerate() {
            c.label(x + 12, y + n as i32 * ROW + 2, name, 16, BLACK);
        }
        y += 4 * ROW + 14;
        c.label(x, y + 2, "RTC keeps local time", 22, BLACK);
    }

    fn overlay(&self, c: &mut Canvas, ui: &Ui, bounds: Rect) {
        if self.picking {
            self.picker.overlay(c, ui, bounds, timezone::now());
        }
    }
}
