//! The Settings app: a window with a sidebar (Region & Language, Keyboard, Date & Time, Display, Sound, About) and one page at a
//! time. The pages hold widgets (`gui/widgets`); this file routes the mouse and the keys to them, keeps the
//! keyboard focus (Tab) and the status line, and saves `derpos.conf` a moment after the last change.
//!
//! Changes take effect at once (they go through `settings::set`, `keymap` and `clock`, which the tray and the
//! shell read as well). Saving needs the boot volume to be free: `host.rs` says when it is.

mod about;
mod datetime;
mod display;
mod host;
mod keyboard;
mod location;
mod map;
mod region;
mod sound;
mod timeapi;
mod timezone;
mod zonedata;

use super::draw::{Canvas, Rect};
use super::trace;
use super::widgets::{Button, Ev, Item, Label, ListBox, Ui, Widget};
use crate::i18n::{T, tr};
pub use host::setup_wanted;

use about::About;
use alloc::string::String;
use alloc::vec::Vec;
use datetime::DateTime;
use display::Display;
use keyboard::Keyboard;
use location::Location;
use region::Region;
use sound::Sound;

/// A page of the sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pg {
    Region,
    Keyboard,
    DateTime,
    About,
    Location,
    Display,
    Sound,
}

/// The pages: sidebar text and the short name the trace uses.
const PAGES: [(Pg, T, &str); 7] = [
    (Pg::Region, T::RegionLanguage, "region"),
    (Pg::Keyboard, T::Keyboard, "keyboard"),
    (Pg::DateTime, T::DateTime, "datetime"),
    (Pg::Display, T::Display, "display"),
    (Pg::Sound, T::Sound, "sound"),
    (Pg::About, T::About, "about"),
    (Pg::Location, T::AutoLocalisation, "location"),
];

/// Width of the sidebar and the margins.
const SIDE: i32 = 150;
const GAP: i32 = 10;
const FOOT: i32 = 34;

/// What the pages share with the window.
pub struct Env {
    pub status: String,
    /// Uptime ticks, set once per frame.
    pub ticks: u64,
    /// A change was made and the file has not been written since (or the write failed).
    pub dirty: bool,
    /// Write `derpos.conf` in this frame.
    pub save_now: bool,
    /// A choice of resolution to be written to its file in this frame.
    pub resolution: Option<crate::resolution::Choice>,
    /// The page asks for the focus on this widget of the Tab order (the page's own start at 1).
    pub focus: Option<usize>,
}

impl Env {
    /// A setting changed: it is applied already, and written to `derpos.conf` in this frame.
    pub fn changed(&mut self) {
        self.dirty = true;
        self.save_now = true;
    }
}

/// One page of the app.
trait Page {
    /// Places the widgets inside `area`.
    fn layout(&mut self, area: Rect);
    /// The widgets in Tab order. Their number and order must match `event`.
    fn widgets(&mut self) -> Vec<&mut dyn Widget>;
    /// Widget `index` of `widgets()` reported `ev`.
    fn event(&mut self, index: usize, ev: Ev, env: &mut Env);
    /// Reads the settings again (they were changed elsewhere, or the page was opened).
    fn sync(&mut self);
    /// Once per frame: live values (the clock, the uptime).
    fn tick(&mut self, _env: &mut Env) {}
    /// Fixed parts under the widgets: group boxes, captions, the Examples.
    fn paint(&self, c: &mut Canvas, ui: &Ui);
    /// Over everything (a tooltip).
    fn overlay(&self, _c: &mut Canvas, _ui: &Ui, _bounds: Rect) {}
    /// "Reset to defaults": puts the settings of this page back.
    fn reset(&mut self, _env: &mut Env) {}
    /// Does the page have settings to reset?
    fn resettable(&self) -> bool {
        true
    }
}

struct Pages {
    region: Region,
    keyboard: Keyboard,
    datetime: DateTime,
    about: About,
    location: Location,
    display: Display,
    sound: Sound,
}

impl Pages {
    fn get(&mut self, page: Pg) -> &mut dyn Page {
        match page {
            Pg::Region => &mut self.region,
            Pg::Keyboard => &mut self.keyboard,
            Pg::DateTime => &mut self.datetime,
            Pg::About => &mut self.about,
            Pg::Location => &mut self.location,
            Pg::Display => &mut self.display,
            Pg::Sound => &mut self.sound,
        }
    }
}

pub struct SettingsApp {
    page: Pg,
    pages: Pages,
    sidebar: ListBox,
    reset: Button,
    /// The first setup (no settings file yet): the Done button closes the window.
    done: Button,
    setup: bool,
    finished: bool,
    status: Label,
    /// Index into the Tab order: 0 the sidebar, then the page's widgets, then "Reset to defaults" (and Done).
    focus: usize,
    env: Env,
    seen: (u32, u32),
}

fn page_name(page: Pg) -> &'static str {
    PAGES.iter().find(|p| p.0 == page).map_or("", |p| p.2)
}

impl SettingsApp {
    pub fn new(page: Pg, setup: bool) -> SettingsApp {
        let mut sidebar = ListBox::new();
        sidebar.items = PAGES.iter().map(|p| Item::new(tr(p.1))).collect();
        let mut app = SettingsApp {
            page,
            pages: Pages {
                region: Region::new(),
                keyboard: Keyboard::new(),
                datetime: DateTime::new(),
                about: About::new(),
                location: Location::new(),
                display: Display::new(),
                sound: Sound::new(),
            },
            sidebar,
            reset: Button::new(tr(T::ResetDefaults)),
            done: Button::new(tr(T::Done)),
            setup,
            finished: false,
            status: Label::new(""),
            focus: 0,
            env: Env { status: String::new(), ticks: 0, dirty: false, save_now: false, resolution: None, focus: None },
            seen: (u32::MAX, u32::MAX),
        };
        if setup {
            app.env.status = String::from("Welcome: choose region, keyboard and time zone, then press Done");
        }
        trace::line(&alloc::format!(
            "gui: settings opened: {}{}",
            page_name(page),
            if setup { " (setup)" } else { "" }
        ));
        trace::line(&zonedata::report());
        app.show(page);
        app
    }

    /// Shows a page (the window is open already: a click on the clock or on the keyboard indicator).
    pub fn show(&mut self, page: Pg) {
        self.page = page;
        self.sidebar.selected = PAGES.iter().position(|p| p.0 == page);
        self.focus = if page == Pg::Region { 0 } else { 1 };
        self.seen = (u32::MAX, u32::MAX);
        trace::line(&alloc::format!("gui: settings page: {}", page_name(page)));
    }

    /// The widgets in Tab order, with the page's.
    fn all(&mut self) -> Vec<&mut dyn Widget> {
        let mut all: Vec<&mut dyn Widget> = Vec::new();
        all.push(&mut self.sidebar);
        all.extend(self.pages.get(self.page).widgets());
        all.push(&mut self.reset);
        if self.setup {
            all.push(&mut self.done);
        }
        all
    }

    fn layout(&mut self, content: Rect) {
        let body = Rect::new(content.x + GAP, content.y + GAP, content.w - 2 * GAP, content.h - 2 * GAP - FOOT);
        self.sidebar.rect = Rect::new(body.x, body.y, SIDE, body.h);
        let page = Rect::new(body.x + SIDE + GAP, body.y, (body.w - SIDE - GAP).max(0), body.h);
        self.pages.get(self.page).layout(page);
        let foot = body.y + body.h + GAP;
        let right = content.x + content.w - GAP;
        self.done.rect = Rect::new(right - 80, foot, 80, 26);
        let reset_end = if self.setup { self.done.rect.x - GAP } else { right };
        self.reset.rect = Rect::new(reset_end - 150, foot, 150, 26);
        self.status.rect = Rect::new(body.x, foot + 5, (self.reset.rect.x - body.x - GAP).max(0), 16);
    }

    /// Reads the settings again when something else changed them.
    fn follow(&mut self) {
        let now = (crate::settings::generation(), crate::keymap::generation());
        if now != self.seen {
            self.seen = now;
            self.pages.get(self.page).sync();
            // the language may have changed: the texts of the window follow at once
            for (item, page) in self.sidebar.items.iter_mut().zip(PAGES.iter()) {
                item.text = String::from(tr(page.1));
            }
            self.reset.text = String::from(tr(T::ResetDefaults));
            self.done.text = String::from(tr(T::Done));
        }
    }

    /// Draws the content of the window into `content`.
    pub fn draw(&mut self, c: &mut Canvas, content: Rect, ui: &Ui, ticks: u64) {
        self.env.ticks = ticks;
        self.layout(content);
        self.follow();
        self.pages.get(self.page).tick(&mut self.env);
        self.reset.enabled = self.pages.get(self.page).resettable();
        self.status.set(&self.env.status);
        let page = self.pages.get(self.page);
        page.paint(c, ui);
        let focus = self.focus;
        let all = self.all();
        for (n, w) in all.iter().enumerate() {
            w.draw(c, ui, n == focus);
        }
        for w in all.iter() {
            w.draw_popup(c, ui);
        }
        drop(all);
        self.status.draw(c);
        self.pages.get(self.page).overlay(c, ui, content);
    }

    /// A press of the left button at a point.
    pub fn press(&mut self, content: Rect, x: i32, y: i32) {
        self.layout(content);
        let old = self.focus;
        let (target, ev) = {
            let mut all = self.all();
            let open = all.iter().position(|w| w.is_open());
            let hit = match open {
                Some(i) if all.get(i).is_some_and(|w| w.hit(x, y)) => Some(i),
                Some(i) => {
                    // a click outside an open list closes it and does nothing else
                    if let Some(w) = all.get_mut(i) {
                        w.blur();
                    }
                    return;
                }
                None => all.iter().rposition(|w| w.enabled() && w.hit(x, y)),
            };
            match hit {
                Some(i) => {
                    if i != old
                        && let Some(w) = all.get_mut(old)
                    {
                        w.blur();
                    }
                    (Some(i), all.get_mut(i).map_or(Ev::None, |w| w.press(x, y)))
                }
                None => (None, Ev::None),
            }
        };
        if let Some(i) = target {
            self.focus = i;
            self.route(i, ev);
        }
    }

    /// The pointer moved with the left button held: a scroll bar thumb that was grabbed follows it.
    pub fn drag(&mut self, x: i32, y: i32) {
        let focus = self.focus;
        let mut all = self.all();
        let index = all.iter().position(|w| w.is_open()).unwrap_or(focus);
        if let Some(w) = all.get_mut(index) {
            w.drag(x, y);
        }
    }

    /// The left button went up.
    pub fn release(&mut self) {
        for w in self.all() {
            w.release();
        }
    }

    /// Wheel steps (positive: up) with the pointer at a point: the open list, else the widget under the pointer.
    pub fn wheel(&mut self, content: Rect, x: i32, y: i32, steps: i32) {
        self.layout(content);
        let mut all = self.all();
        let target = match all.iter().position(|w| w.is_open()) {
            Some(i) => Some(i),
            None => all.iter().rposition(|w| w.enabled() && w.hit(x, y)),
        };
        if let Some(w) = target.and_then(|i| all.get_mut(i)) {
            w.wheel(steps);
        }
    }

    /// A key for the focused widget (or the open list); Tab moves the focus.
    pub fn key(&mut self, c: char) {
        if c == '\t' {
            self.next_focus();
            return;
        }
        let focus = self.focus;
        let (index, ev) = {
            let mut all = self.all();
            let index = all.iter().position(|w| w.is_open()).unwrap_or(focus);
            (index, all.get_mut(index).map_or(Ev::None, |w| w.key(c)))
        };
        self.route(index, ev);
    }

    fn next_focus(&mut self) {
        let focus = self.focus;
        let mut all = self.all();
        let count = all.len();
        let old = focus.min(count.saturating_sub(1));
        if let Some(w) = all.get_mut(old) {
            w.blur();
        }
        let next = (1..=count).map(|step| (old + step) % count).find(|&i| all.get(i).is_some_and(|w| w.enabled()));
        drop(all);
        self.focus = next.unwrap_or(old);
    }

    /// Widget `index` of the Tab order reported something.
    fn route(&mut self, index: usize, ev: Ev) {
        if ev == Ev::None {
            return;
        }
        let footer = 1 + self.setup as usize; // Reset to defaults, and Done during the setup
        let first_footer = self.all().len().saturating_sub(footer);
        if index == 0 {
            let chosen = self.sidebar.selected.and_then(|n| PAGES.get(n)).map(|p| p.0);
            if let Some(page) = chosen.filter(|&p| p != self.page) {
                self.show(page);
                self.focus = 0;
            }
        } else if index == first_footer {
            self.pages.get(self.page).reset(&mut self.env);
            self.pages.get(self.page).sync();
            trace::line(&alloc::format!("gui: settings reset: {}", page_name(self.page)));
        } else if index > first_footer {
            self.finished = true;
            trace::line("gui: settings setup done");
        } else {
            self.pages.get(self.page).event(index - 1, ev, &mut self.env);
            if let Some(focus) = self.env.focus.take() {
                self.focus = focus;
            }
        }
    }
}
